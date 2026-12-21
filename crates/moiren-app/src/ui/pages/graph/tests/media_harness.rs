// Shared media-card fixtures and pointer gestures for the graph page tests.
use super::*;
use crate::service::{AppRequest, GraphEdit, MediaEdit, ServiceRuntime, Track};
use crate::ui::pages::graph::graph_canvas::MediaLayout;
use moiren_core::graph::{NodeId, NodeKind};
use std::path::Path;

/// A media card parked at an explicit spot, clear of every other card, so
/// the pointer events below always land on its own waveform strip.
pub(super) fn place_at(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    node: NodeId,
    x: f32,
    y: f32,
) {
    view.update(cx, |shell, cx| {
        shell.graph_view.node_positions.insert(node, (x, y));
        cx.notify();
    });
    wait_for_graph(view, cx, |graph| graph.node(node).is_some());
}

/// The card's projected media layout in the current frame, plus its
/// projected track count (the same number `MediaLayout::row` wants).
pub(super) fn media_layout(frame: &CanvasFrame, node: NodeId) -> (MediaLayout, usize) {
    let (card, layout) = frame
        .world
        .nodes
        .iter()
        .zip(&frame.nodes)
        .find(|(card, _)| card.node_id == Some(node))
        .expect("media card in the frame");
    let media = layout.media.as_ref().expect("media body layout");
    let tracks = card.media.as_ref().map_or(0, |media| media.tracks.len());
    (media.clone(), tracks)
}

pub(super) fn press(cx: &mut VisualTestContext, position: Point<Pixels>) {
    cx.simulate_mouse_move(position, None, Modifiers::default());
    cx.simulate_mouse_down(position, MouseButton::Left, Modifiers::default());
}

pub(super) fn drag_to(cx: &mut VisualTestContext, position: Point<Pixels>) {
    cx.simulate_mouse_move(position, Some(MouseButton::Left), Modifiers::default());
}

pub(super) fn up(cx: &mut VisualTestContext, position: Point<Pixels>) {
    cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());
}

/// The shared card on a clear 1440×900 canvas with the side panels shut,
/// the node parked at (700, 400), and its service still running.
fn base_card(
    cx: &mut gpui_kit::TestAppContext,
) -> (
    Entity<StudioShell>,
    &mut VisualTestContext,
    ServiceRuntime,
    NodeId,
) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    settle_panels(cx);
    let node = add_node(&view, cx, NodeKind::MediaPlaylist);
    place_at(&view, cx, node, 700., 400.);
    (view, cx, runtime, node)
}

pub(super) fn add_tracks(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    node: NodeId,
    count: usize,
    track: impl Fn(usize) -> Track,
) {
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::EditGraph(GraphEdit::EditMedia {
                node,
                edit: MediaEdit::AddTracks {
                    playlist: 0,
                    tracks: (0..count).map(track).collect(),
                    at: None,
                },
            }));
        });
    });
    wait_for_graph(view, cx, |graph| {
        graph
            .node(node)
            .and_then(|entry| entry.media.as_ref())
            .and_then(|media| media.active())
            .is_some_and(|list| list.tracks.len() == count)
    });
}

/// A media card alone on a clear canvas, its service state settled, carrying
/// `tracks` fake entries so the fixed row window either overflows or not.
pub(super) fn media_card(
    cx: &mut gpui_kit::TestAppContext,
    tracks: usize,
) -> (
    Entity<StudioShell>,
    &mut VisualTestContext,
    ServiceRuntime,
    NodeId,
) {
    let (view, cx, runtime, node) = base_card(cx);
    if tracks > 0 {
        add_tracks(&view, cx, node, tracks, |index| Track {
            path: Path::new("C:/media").join(format!("t{index}.wav")),
            title: format!("t{index}"),
            duration_secs: None,
        });
    }
    (view, cx, runtime, node)
}

/// A media card alone on a clear canvas, its service state settled.
pub(super) fn media_card_with(
    cx: &mut gpui_kit::TestAppContext,
    tracks: impl FnOnce(&Entity<StudioShell>, &mut VisualTestContext, NodeId),
) -> (
    Entity<StudioShell>,
    &mut VisualTestContext,
    ServiceRuntime,
    NodeId,
) {
    let (view, cx, runtime, node) = base_card(cx);
    tracks(&view, cx, node);
    (view, cx, runtime, node)
}

/// A media card alone on a clear canvas with two tracks, its service left
/// running so the presses below land in the test dispatch ledger.
pub(super) fn media_card_two_tracks(
    cx: &mut gpui_kit::TestAppContext,
) -> (
    Entity<StudioShell>,
    &mut VisualTestContext,
    ServiceRuntime,
    NodeId,
) {
    let (view, cx, runtime, node) = base_card(cx);
    add_tracks(&view, cx, node, 2, |index| {
        let name = if index == 0 { "alpha" } else { "beta" };
        Track {
            path: Path::new("C:/media").join(format!("{name}.wav")),
            title: name.to_string(),
            duration_secs: None,
        }
    });
    (view, cx, runtime, node)
}

/// A media card alone on a clear canvas with seven tracks in its list. The
/// service is stopped before returning, so the crafted hot-layer state below
/// is never overwritten by a later publish.
pub(super) fn media_card_live(
    cx: &mut gpui_kit::TestAppContext,
) -> (Entity<StudioShell>, &mut VisualTestContext, NodeId) {
    let (view, cx, runtime, node) = base_card(cx);
    add_tracks(&view, cx, node, 7, |index| Track {
        path: Path::new("C:/media").join(format!("t{index}.wav")),
        title: format!("Track {index} with a fairly long name"),
        duration_secs: Some(180),
    });
    finish_service(runtime);
    (view, cx, node)
}

/// A media card alone on a clear canvas with three tracks in its list. The
/// service is stopped before returning, so the crafted cover state below is
/// never overwritten by a later publish.
pub(super) fn media_card_cover(
    cx: &mut gpui_kit::TestAppContext,
) -> (Entity<StudioShell>, &mut VisualTestContext, NodeId) {
    let (view, cx, runtime, node) = base_card(cx);
    add_tracks(&view, cx, node, 3, |index| Track {
        path: Path::new("C:/media").join(format!("t{index}.wav")),
        title: format!("Track {index}"),
        duration_secs: Some(180),
    });
    finish_service(runtime);
    (view, cx, node)
}

/// The same card with `tracks` long-titled tracks.
pub(super) fn stocked_media_card(
    cx: &mut gpui_kit::TestAppContext,
    tracks: usize,
) -> (
    Entity<StudioShell>,
    &mut VisualTestContext,
    ServiceRuntime,
    NodeId,
) {
    let (view, cx, runtime, node) = base_card(cx);
    add_tracks(&view, cx, node, tracks, |index| Track {
        path: Path::new("C:/media").join(format!("t{index}.wav")),
        title: format!("Track {index} with a fairly long name"),
        duration_secs: Some(180),
    });
    (view, cx, runtime, node)
}

/// A media card alone on a clear canvas with seven long-titled tracks.
pub(super) fn media_card_drag(
    cx: &mut gpui_kit::TestAppContext,
) -> (
    Entity<StudioShell>,
    &mut VisualTestContext,
    ServiceRuntime,
    NodeId,
) {
    stocked_media_card(cx, 7)
}

/// A media card alone on a clear canvas with an empty list, its service
/// stopped after the graph landed: the crafts below write the import list
/// straight into the shell's snapshot, and a later service poll must not
/// overwrite them (the `media_live` fixtures' rule).
pub(super) fn media_card_import(
    cx: &mut gpui_kit::TestAppContext,
) -> (Entity<StudioShell>, &mut VisualTestContext, NodeId) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    settle_panels(cx);
    let node = add_node(&view, cx, NodeKind::MediaPlaylist);
    view.update(cx, |shell, cx| {
        shell.graph_view.node_positions.insert(node, (700., 400.));
        cx.notify();
    });
    render(cx);
    finish_service(runtime);
    // Absorb the first-notification rebuild a full-window refresh can spend
    // on the retained-frame bookkeeping, so the measured cache starts settled.
    view.update(cx, |_, cx| cx.notify());
    cached_frame(cx);
    (view, cx, node)
}
