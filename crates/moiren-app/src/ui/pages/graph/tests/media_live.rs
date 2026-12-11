//! The media card's hot layer: clocks, playing bars, import progress and
//! the hover dress render through a real window without panicking across
//! every state the layer owns.

use super::*;

use crate::service::{MediaCard, MediaImport, MediaPhase, MediaSnapshot, Track};
use crate::ui::pages::graph::graph_canvas::MediaControl;
use moiren_core::graph::NodeKind;
use std::path::Path;

/// A media card alone on a clear canvas with seven tracks in its list
/// (one row past the fixed window, like a real playlist). The service is
/// stopped before returning, so the crafted hot-layer state below is
/// never overwritten by a later publish.
fn media_card(
    cx: &mut gpui_kit::TestAppContext,
) -> (
    Entity<StudioShell>,
    &mut gpui_kit::VisualTestContext,
    moiren_core::graph::NodeId,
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
    view.update(cx, |shell, cx| {
        shell.graph_view.node_positions.insert(node, (700., 400.));
        cx.notify();
    });
    wait_for_graph(&view, cx, |graph| graph.node(node).is_some());
    let track = |index: usize| Track {
        path: Path::new("C:/media").join(format!("t{index}.wav")),
        title: format!("Track {index} with a fairly long name"),
        duration_secs: Some(180),
    };
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(crate::service::AppRequest::EditGraph(
                crate::service::GraphEdit::EditMedia {
                    node,
                    edit: crate::service::MediaEdit::AddTracks {
                        playlist: 0,
                        tracks: (0..7).map(track).collect(),
                        at: None,
                    },
                },
            ));
        });
    });
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(node)
            .and_then(|entry| entry.media.as_ref())
            .and_then(|media| media.active())
            .is_some_and(|list| list.tracks.len() == 7)
    });
    finish_service(runtime);
    (view, cx, node)
}

/// Replaces the node's playback card and runtime reading in the snapshot
/// and notifies, the way a capture fixture publishes observed state.
fn craft_playback(
    view: &Entity<StudioShell>,
    cx: &mut gpui_kit::VisualTestContext,
    node: moiren_core::graph::NodeId,
    phase: MediaPhase,
    error: Option<&'static str>,
) {
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            let snapshot = Arc::make_mut(&mut state.snapshot);
            let graph = Arc::make_mut(&mut snapshot.graph);
            graph.media.retain(|card| card.node != node);
            graph.media.push(MediaCard {
                node,
                phase,
                current: Some(2),
                missing: vec![1],
            });
            snapshot.media.retain(|entry| entry.node != node);
            snapshot.media.push(MediaSnapshot {
                node,
                phase,
                current: Some(2),
                position_ms: 61_000,
                duration_ms: Some(180_000),
                underruns: 0,
                error,
            });
        });
        cx.notify();
    });
}

/// Adds an in-flight import scan for the node to the snapshot.
fn craft_import(
    view: &Entity<StudioShell>,
    cx: &mut gpui_kit::VisualTestContext,
    node: moiren_core::graph::NodeId,
) {
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            let snapshot = Arc::make_mut(&mut state.snapshot);
            snapshot.media_imports.retain(|entry| entry.node != node);
            snapshot.media_imports.push(MediaImport {
                node,
                playlist: 0,
                scanned: 5,
                found: 3,
            });
        });
        cx.notify();
    });
}

fn hover(
    view: &Entity<StudioShell>,
    cx: &mut gpui_kit::VisualTestContext,
    node: moiren_core::graph::NodeId,
    control: MediaControl,
) {
    view.update(cx, |shell, cx| {
        shell.graph_view.hovered_media = Some((node, control));
        cx.notify();
    });
}

#[gpui_kit::test]
fn playing_readouts_bars_and_import_progress_render_without_panicking(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, node) = media_card(cx);
    // The crafted state is written straight into the shell's snapshot (the
    // service is already finished), so it is visible to the very next frame
    // — polling here would only apply the queued publish over it.
    craft_playback(&view, cx, node, MediaPhase::Playing, None);
    craft_import(&view, cx, node);
    render(cx);
}

/// A stopped line lends its clock to the import progress once the list
/// has rows: the notice line those rows now occupy stays theirs.
#[gpui_kit::test]
fn an_import_into_a_stocked_list_reports_in_the_clock_slot_without_panicking(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, node) = media_card(cx);
    craft_import(&view, cx, node);
    render(cx);
}

#[gpui_kit::test]
fn hovering_the_mode_button_paints_its_hint_without_panicking(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, node) = media_card(cx);
    hover(&view, cx, node, MediaControl::Mode);
    render(cx);
}

#[gpui_kit::test]
fn hovering_a_row_handle_paints_the_row_dress_without_panicking(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, node) = media_card(cx);
    hover(&view, cx, node, MediaControl::Handle { index: 2 });
    render(cx);
}

#[gpui_kit::test]
fn a_failed_play_slot_hover_names_the_failure_reason_without_panicking(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, node) = media_card(cx);
    craft_playback(
        &view,
        cx,
        node,
        MediaPhase::Failed,
        Some("Start audio before playback"),
    );
    hover(&view, cx, node, MediaControl::PlayPause);
    render(cx);
}
