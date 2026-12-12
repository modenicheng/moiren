//! The playlist chip's anchored dropdown: opening it from the chip, the
//! switch and new-list rows, the outside-press and Escape dismissal, and
//! the card chip showing the newly active list's name. Every behavior is
//! clicked through the real window and asserted against the snapshot the
//! service published back.

use super::*;

use crate::service::{AppRequest, GraphEdit, MediaEdit, ServiceRuntime, Track};
use moiren_core::graph::NodeKind;

/// A media card with a second playlist ("Second"), alone on a clear
/// canvas, its service state settled.
fn menu_fixture(
    cx: &mut gpui_kit::TestAppContext,
) -> (
    Entity<StudioShell>,
    &mut VisualTestContext,
    ServiceRuntime,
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
    place_at(&view, cx, node, 700., 400.);
    edit_media(
        &view,
        cx,
        node,
        MediaEdit::AddPlaylist {
            name: "Second".to_owned(),
        },
    );
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(node)
            .and_then(|entry| entry.media.as_ref())
            .is_some_and(|media| media.playlists.len() == 2)
    });
    (view, cx, runtime, node)
}

/// The default rig's fixed chain owns the fit layout's first band; a media
/// card parked at an explicit spot stays clear of every other card, so the
/// presses below can never land on a covering card.
fn place_at(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    node: moiren_core::graph::NodeId,
    x: f32,
    y: f32,
) {
    view.update(cx, |shell, cx| {
        shell.graph_view.node_positions.insert(node, (x, y));
        cx.notify();
    });
    wait_for_graph(view, cx, |graph| graph.node(node).is_some());
}

/// Dispatches one media edit for `node` straight to the service — the
/// same request the menu rows send, minus the pointer trip.
fn edit_media(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    node: moiren_core::graph::NodeId,
    edit: MediaEdit,
) {
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::EditGraph(GraphEdit::EditMedia { node, edit }))
        })
    });
}

/// The card's projected media layout in the current frame.
fn media_layout(
    frame: &CanvasFrame,
    node: moiren_core::graph::NodeId,
) -> crate::ui::pages::graph::graph_canvas::MediaLayout {
    let (_, layout) = frame
        .world
        .nodes
        .iter()
        .zip(&frame.nodes)
        .find(|(card, _)| card.node_id == Some(node))
        .expect("media card in the frame");
    layout.media.as_ref().expect("media body layout").clone()
}

/// Presses the card's playlist chip: the chip's window rect off the
/// current frame, mouse down + up at its center.
fn press_chip(frame: &CanvasFrame, node: moiren_core::graph::NodeId, cx: &mut VisualTestContext) {
    let center = frame
        .window_rect(media_layout(frame, node).playlist_chip)
        .center();
    cx.simulate_mouse_down(center, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(center, MouseButton::Left, Modifiers::default());
}

/// Opens the playlist menu over the fixture's card and returns the node.
fn open_menu(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    node: moiren_core::graph::NodeId,
) {
    let frame = canvas_frame(view, cx);
    press_chip(&frame, node, cx);
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.graph_view.playlist_menu.map(|menu| menu.node),
            Some(node)
        );
    });
}

#[gpui_kit::test]
fn pressing_the_chip_opens_the_playlist_menu(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, node) = menu_fixture(cx);
    let frame = canvas_frame(&view, cx);
    press_chip(&frame, node, cx);
    // The press selects its card first, like every card control.
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.graph_view.playlist_menu.map(|menu| menu.node),
            Some(node)
        );
        assert_eq!(shell.selection.node, Some(node));
    });
    render(cx);
    cx.update(|window, _| {
        assert!(window.find("playlist-menu").visible());
        assert!(window.find("playlist-menu-item-0").visible());
        assert!(window.find("playlist-menu-item-1").visible());
        assert!(window.find("playlist-menu-new").visible());
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn clicking_a_menu_row_switches_the_active_playlist_and_closes(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, node) = menu_fixture(cx);
    open_menu(&view, cx, node);
    cx.update(|window, cx| window.click("playlist-menu-item-1", cx));
    view.update(cx, |shell, _| {
        assert!(shell.graph_view.playlist_menu.is_none());
    });
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(node)
            .and_then(|entry| entry.media.as_ref())
            .is_some_and(|media| media.active == 1)
    });
    render(cx);
    cx.update(|window, _| assert!(window.try_find("playlist-menu").is_none()));
    finish_service(runtime);
}

#[gpui_kit::test]
fn the_new_playlist_row_appends_a_list_and_keeps_the_active_one(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, node) = menu_fixture(cx);
    open_menu(&view, cx, node);
    cx.update(|window, cx| window.click("playlist-menu-new", cx));
    view.update(cx, |shell, _| {
        assert!(shell.graph_view.playlist_menu.is_none());
    });
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(node)
            .and_then(|entry| entry.media.as_ref())
            .is_some_and(|media| {
                media.playlists.len() == 3
                    && media.active == 0
                    && media.playlists[2].name == "Playlist"
            })
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn escape_closes_the_playlist_menu_without_touching_state(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, node) = menu_fixture(cx);
    open_menu(&view, cx, node);
    cx.simulate_keystrokes("escape");
    view.update(cx, |shell, _| {
        assert!(shell.graph_view.playlist_menu.is_none());
    });
    render(cx);
    cx.update(|window, _| assert!(window.try_find("playlist-menu").is_none()));
    // The dismissal changed nothing about the lists.
    view.update(cx, |shell, cx| {
        let media = shell
            .state
            .read(cx)
            .snapshot
            .graph
            .node(node)
            .unwrap()
            .media
            .clone()
            .unwrap();
        assert_eq!(media.playlists.len(), 2);
        assert_eq!(media.active, 0);
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn a_press_outside_the_menu_only_closes_it(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, node) = menu_fixture(cx);
    open_menu(&view, cx, node);
    let frame = canvas_frame(&view, cx);
    let camera = view.update(cx, |shell, _| shell.graph_view.camera);
    // Canvas blank space, clear of every card and HUD.
    let outside = frame.bounds.origin + point(px(20.), frame.bounds.size.height - px(20.));
    cx.simulate_mouse_down(outside, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(outside, MouseButton::Left, Modifiers::default());
    view.update(cx, |shell, cx| {
        assert!(shell.graph_view.playlist_menu.is_none());
        // The occluding layer consumed the press: no pan, no rubber band,
        // no selection pass-through, no list change.
        assert_eq!(shell.graph_view.camera, camera);
        assert_eq!(shell.selection.node, Some(node));
        let media = shell
            .state
            .read(cx)
            .snapshot
            .graph
            .node(node)
            .unwrap()
            .media
            .clone()
            .unwrap();
        assert_eq!(media.playlists.len(), 2);
        assert_eq!(media.active, 0);
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn the_card_chip_shows_the_newly_active_playlist_name(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, node) = menu_fixture(cx);
    open_menu(&view, cx, node);
    cx.update(|window, cx| window.click("playlist-menu-item-1", cx));
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(node)
            .and_then(|entry| entry.media.as_ref())
            .is_some_and(|media| media.active == 1)
    });
    // Re-project the frame: the chip reads the active list's name.
    let frame = canvas_frame(&view, cx);
    let card = frame
        .world
        .nodes
        .iter()
        .find(|card| card.node_id == Some(node))
        .expect("media card in the frame");
    assert_eq!(
        card.media
            .as_ref()
            .map(|media| media.playlist_name.as_str()),
        Some("Second")
    );
    finish_service(runtime);
}

/// How many track rows the cached painter has drawn since the test thread
/// started (the shaping cache's census).
fn rows_painted(view: &Entity<StudioShell>, cx: &mut VisualTestContext) -> usize {
    view.update(cx, |shell, _| shell.graph_view.shapes.borrow().rows_painted)
}

/// Switching to a playlist short enough to fit the window keeps the rows on
/// screen. The long list was scrolled down, and its stored offset reaches
/// past the short list's end: the cached painter picks its first row by the
/// raw offset and would find no row to draw, leaving the window blank over
/// the hot layer's playing bars. The render-time sync fits the offset to
/// the new list before anything reads it.
#[gpui_kit::test]
fn switching_to_a_shorter_playlist_keeps_the_rows_on_screen(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, node) = menu_fixture(cx);
    place_at(&view, cx, node, 700., 400.);
    let track = |name: &str| Track {
        path: std::path::Path::new("C:/media").join(format!("{name}.wav")),
        title: name.to_owned(),
        duration_secs: None,
    };
    let tracks = |count: usize| {
        (0..count)
            .map(|index| track(&format!("track-{index}")))
            .collect()
    };
    edit_media(
        &view,
        cx,
        node,
        MediaEdit::AddTracks {
            playlist: 0,
            tracks: tracks(9),
            at: None,
        },
    );
    // The second list is a subset of the first: the same leading tracks.
    edit_media(
        &view,
        cx,
        node,
        MediaEdit::AddTracks {
            playlist: 1,
            tracks: tracks(3),
            at: None,
        },
    );
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(node)
            .and_then(|entry| entry.media.as_ref())
            .is_some_and(|media| {
                media.playlists.len() == 2
                    && media.playlists[0].tracks.len() == 9
                    && media.playlists[1].tracks.len() == 3
            })
    });
    // The long list, scrolled four rows down — inside its own range.
    let scrolled = 4. * crate::ui::theme::card::MEDIA_ROW_H;
    view.update(cx, |shell, cx| {
        shell.graph_view.media_scroll.set(node, scrolled);
        cx.notify();
    });
    render(cx);
    view.read_with(cx, |shell, _| {
        assert_eq!(shell.graph_view.media_scroll.get(node), scrolled);
    });
    edit_media(
        &view,
        cx,
        node,
        MediaEdit::SetActivePlaylist { playlist: 1 },
    );
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(node)
            .and_then(|entry| entry.media.as_ref())
            .is_some_and(|media| {
                media.active == 1 && media.active().is_some_and(|list| list.tracks.len() == 3)
            })
    });
    view.read_with(cx, |shell, _| {
        assert_eq!(
            shell.graph_view.media_scroll.get(node),
            0.,
            "the offset is fitted to the short list before anything reads it"
        );
    });
    let before = rows_painted(&view, cx);
    render(cx);
    let after = rows_painted(&view, cx);
    assert!(
        after >= before + 3,
        "the short list's three rows are drawn: {before} -> {after}"
    );
    finish_service(runtime);
}
