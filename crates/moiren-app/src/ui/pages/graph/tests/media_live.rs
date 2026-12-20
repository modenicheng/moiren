//! The media card's hot layer: clocks, playing bars, import progress and
//! the hover dress render through a real window without panicking across
//! every state the layer owns.

use super::*;

use crate::service::{MediaCard, MediaImport, MediaPhase, MediaSnapshot, Track};
use crate::ui::pages::graph::graph_canvas::MediaControl;
use crate::ui::pages::graph::media::hover::{HandleFade, HandleSlot};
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
                // This fixture speaks for the transport clocks and the hot
                // layer's dress; the console analysis is not its subject.
                analysis: None,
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

/// The media card's projected index in a fresh canvas frame, so the tests
/// below can read its geometry.
fn media_index(frame: &CanvasFrame, node: moiren_core::graph::NodeId) -> usize {
    frame
        .world
        .nodes
        .iter()
        .position(|probe| probe.node_id == Some(node))
        .expect("the media card is projected")
}

/// The window position of a list row's center, read off a fresh canvas
/// frame so a simulated pointer lands exactly where the hit test looks.
fn row_position(
    view: &Entity<StudioShell>,
    cx: &mut gpui_kit::VisualTestContext,
    node: moiren_core::graph::NodeId,
    row: usize,
) -> Point<Pixels> {
    let frame = canvas_frame(view, cx);
    let index = media_index(&frame, node);
    let tracks = frame.world.nodes[index]
        .media
        .as_ref()
        .expect("the media card projects its playlist")
        .tracks
        .len();
    let layout = frame.nodes[index]
        .media
        .as_ref()
        .expect("the media card has a media layout");
    let row = layout.row(tracks, row, frame.media_scroll(node));
    frame.bounds.origin + point(px(row.bounds.center().x), px(row.bounds.center().y))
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

/// While playing, the hovered playing row hands its handle slot to the
/// grip (the bars stand down) and hovering any other row keeps the playing
/// row's bars: both dresses render without panicking.
#[gpui_kit::test]
fn hovering_the_playing_row_and_any_other_row_while_playing_renders_without_panicking(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, node) = media_card(cx);
    craft_playback(&view, cx, node, MediaPhase::Playing, None);
    hover(&view, cx, node, MediaControl::Row { index: 2 });
    render(cx);
    hover(&view, cx, node, MediaControl::Row { index: 0 });
    render(cx);
}

/// A half-scrolled list: the row cut by the window's bottom edge dresses
/// only inside the list window — wash, re-drawn content, grip and remove —
/// never spilling into the transport row or the footer.
#[gpui_kit::test]
fn a_row_cut_by_the_list_window_dresses_only_inside_it(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, node) = media_card(cx);
    view.update(cx, |shell, cx| {
        // Half a row up: row 5 sticks half past the window's bottom edge.
        shell
            .graph_view
            .media_scroll
            .set(node, crate::ui::theme::card::MEDIA_ROW_H / 2.);
        shell.graph_view.hovered_media = Some((node, MediaControl::Row { index: 5 }));
        cx.notify();
    });
    render(cx);
}

/// The handle crossfade arms the frame loop until it settles, whatever the
/// meters and the session do, and stands down once it has: a running fade
/// keeps `frames_wanted` true, and `expire_handle_fade` drops a settled one.
#[gpui_kit::test]
fn a_running_handle_crossfade_keeps_frames_wanted_and_a_settled_one_expires(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, node) = media_card(cx);
    let slot = HandleSlot { node, row: 2 };
    view.update(cx, |shell, cx| {
        shell.graph_view.media_handle_fade =
            Some(HandleFade::begin(None, slot, true, Instant::now()));
        assert!(
            shell.frames_wanted(cx),
            "a running crossfade keeps the frame loop armed"
        );
        shell.graph_view.media_handle_fade = Some(HandleFade::begin(
            None,
            slot,
            true,
            Instant::now() - Duration::from_secs(1),
        ));
        shell.expire_handle_fade();
        assert!(
            shell.graph_view.media_handle_fade.is_none(),
            "a settled crossfade stands the frame loop down"
        );
    });
}

/// Leaving a playing row through the real pointer path swaps the grip's
/// fade-in for its fade-out on that very slot: the fade names the row the
/// pointer left, the frame loop stays armed until it settles, the fading
/// frame renders, and a settled fade expires and stands the loop down.
#[gpui_kit::test]
fn leaving_the_playing_row_through_real_moves_records_its_fade_out(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, node) = media_card(cx);
    craft_playback(&view, cx, node, MediaPhase::Playing, None);
    let on_row = row_position(&view, cx, node, 2);
    // The canvas's blank corner, past every card.
    let frame = canvas_frame(&view, cx);
    let void = frame.bounds.origin + point(px(6.), frame.bounds.size.height - px(6.));
    cx.simulate_mouse_move(on_row, None, Modifiers::default());
    assert_eq!(
        view.read_with(cx, |shell, _| shell.graph_view.hovered_media),
        Some((node, MediaControl::Row { index: 2 })),
        "the move onto the playing row tracks its hover"
    );
    render(cx);
    cx.simulate_mouse_move(void, None, Modifiers::default());
    assert_eq!(
        view.read_with(cx, |shell, _| shell.graph_view.hovered_media),
        None,
        "the move off the card clears the hover"
    );
    view.read_with(cx, |shell, app| {
        let fade = shell
            .graph_view
            .media_handle_fade
            .expect("leaving the row records the fade-out");
        assert_eq!(
            fade.slot(),
            HandleSlot { node, row: 2 },
            "the fade names the row the pointer left"
        );
        assert!(
            shell.frames_wanted(app),
            "a running fade-out keeps the frame loop armed"
        );
    });
    render(cx);
    view.update(cx, |shell, cx| {
        shell.graph_view.media_handle_fade = Some(HandleFade::begin(
            None,
            HandleSlot { node, row: 2 },
            false,
            Instant::now() - Duration::from_secs(1),
        ));
        shell.expire_handle_fade();
        assert!(shell.graph_view.media_handle_fade.is_none());
        assert!(
            !shell.frames_wanted(cx),
            "a settled fade stands the frame loop down"
        );
    });
}

/// Moving from a row onto the same card's transport button births the row
/// grip's fade-out — the control has no slot of its own — and the button's
/// highlight and the fading grip land in one frame without panicking.
#[gpui_kit::test]
fn moving_from_a_row_to_the_transport_button_fades_the_grip_out(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, node) = media_card(cx);
    craft_playback(&view, cx, node, MediaPhase::Playing, None);
    let on_row = row_position(&view, cx, node, 2);
    let frame = canvas_frame(&view, cx);
    let layout = frame.nodes[media_index(&frame, node)]
        .media
        .as_ref()
        .expect("the media card has a media layout");
    let on_play =
        frame.bounds.origin + point(px(layout.play.center().x), px(layout.play.center().y));
    cx.simulate_mouse_move(on_row, None, Modifiers::default());
    cx.simulate_mouse_move(on_play, None, Modifiers::default());
    view.read_with(cx, |shell, _| {
        assert_eq!(
            shell.graph_view.hovered_media,
            Some((node, MediaControl::PlayPause)),
            "the move lands on the transport button"
        );
        let fade = shell
            .graph_view
            .media_handle_fade
            .expect("leaving the row for a control records the fade-out");
        assert_eq!(
            fade.slot(),
            HandleSlot { node, row: 2 },
            "the fade names the row the pointer left"
        );
    });
    render(cx);
}

/// A row whose grip is fading out while the list scrolls it out of the
/// window paints nothing — and never panics.
#[gpui_kit::test]
fn a_fading_row_scrolled_out_of_the_list_window_renders_without_panicking(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, node) = media_card(cx);
    view.update(cx, |shell, cx| {
        // No row is hovered; row 0's grip fades out on its slot while the
        // list scrolls two rows up, wholly past the window's top edge.
        shell.graph_view.media_handle_fade = Some(HandleFade::begin(
            None,
            HandleSlot { node, row: 0 },
            false,
            Instant::now(),
        ));
        shell
            .graph_view
            .media_scroll
            .set(node, crate::ui::theme::card::MEDIA_ROW_H * 2.);
        cx.notify();
    });
    render(cx);
}
