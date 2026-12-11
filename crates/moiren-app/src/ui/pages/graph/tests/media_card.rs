use super::*;
use crate::service::{AppRequest, GraphEdit, MediaEdit, PlayMode, ServiceRuntime, Track};
use crate::ui::pages::graph::graph_canvas::MediaControl;
use moiren_core::graph::NodeKind;
use std::path::Path;

/// `add_node` resolves the first node of a kind, so a second media card
/// needs its own wait: dispatch an AddNode and return the id that is new.
fn add_media_node(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
) -> moiren_core::graph::NodeId {
    let known = view.update(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .graph
            .nodes()
            .iter()
            .filter(|node| node.kind() == NodeKind::MediaPlaylist)
            .map(|node| node.id())
            .collect::<std::collections::BTreeSet<_>>()
    });
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::EditGraph(GraphEdit::AddNode {
                kind: NodeKind::MediaPlaylist,
                channels: 2,
            }));
        });
    });
    wait_for(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell
                .state
                .read(cx)
                .snapshot
                .graph
                .graph
                .nodes()
                .iter()
                .find(|node| node.kind() == NodeKind::MediaPlaylist && !known.contains(&node.id()))
                .map(|node| node.id())
        })
    })
}

/// Two fake tracks land in the node's active list; the import path itself
/// is exercised by the service tests, the UI only needs rows to click.
fn add_two_tracks(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    node: moiren_core::graph::NodeId,
) {
    let track = |name: &str| Track {
        path: Path::new("C:/media").join(format!("{name}.wav")),
        title: name.to_string(),
        duration_secs: None,
    };
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::EditGraph(GraphEdit::EditMedia {
                node,
                edit: MediaEdit::AddTracks {
                    playlist: 0,
                    tracks: vec![track("alpha"), track("beta")],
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
            .is_some_and(|list| list.tracks.len() == 2)
    });
}

/// The default rig's fixed chain owns the fit layout's first band; a media
/// card parked at an explicit spot stays clear of every other card, so the
/// clicks below can never land on a covering card.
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

/// A media card alone on a clear canvas, its service state settled.
fn media_card(
    cx: &mut gpui_kit::TestAppContext,
    tracks: impl FnOnce(&Entity<StudioShell>, &mut VisualTestContext, moiren_core::graph::NodeId),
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
    tracks(&view, cx, node);
    (view, cx, runtime, node)
}

/// The card's projected media layout in the current frame, plus its
/// projected track count (the same number `MediaLayout::row` wants).
fn media_layout(
    frame: &CanvasFrame,
    node: moiren_core::graph::NodeId,
) -> (crate::ui::pages::graph::graph_canvas::MediaLayout, usize) {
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

fn click(frame: &CanvasFrame, bounds: &gpui_kit::Bounds<f32>, cx: &mut VisualTestContext) {
    let center = frame.window_rect(*bounds).center();
    cx.simulate_click(center, Modifiers::default());
}

fn hovered_media(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
) -> Option<(moiren_core::graph::NodeId, MediaControl)> {
    view.update(cx, |shell, _| shell.graph_view.hovered_media)
}

#[gpui_kit::test]
fn clicking_clear_empties_the_media_list(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, node) = media_card(cx, add_two_tracks);
    let frame = canvas_frame(&view, cx);
    let (media, _) = media_layout(&frame, node);
    click(&frame, &media.clear, cx);
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(node)
            .and_then(|entry| entry.media.as_ref())
            .and_then(|media| media.active())
            .is_some_and(|list| list.tracks.is_empty())
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn clicking_a_track_row_selects_it(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, node) = media_card(cx, add_two_tracks);
    let frame = canvas_frame(&view, cx);
    let (media, tracks) = media_layout(&frame, node);
    let row = media.row(tracks, 0, 0.);
    click(&frame, &row.bounds, cx);
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(node)
            .and_then(|entry| entry.media.as_ref())
            .is_some_and(|media| media.current == Some(0))
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn clicking_the_mode_button_cycles_the_play_mode(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, node) = media_card(cx, |_, _, _| {});
    let frame = canvas_frame(&view, cx);
    let (media, _) = media_layout(&frame, node);
    click(&frame, &media.mode, cx);
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(node)
            .and_then(|entry| entry.media.as_ref())
            .is_some_and(|media| media.mode == PlayMode::SingleLoop)
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn clicking_a_row_end_removes_that_track(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, node) = media_card(cx, add_two_tracks);
    let frame = canvas_frame(&view, cx);
    let (media, tracks) = media_layout(&frame, node);
    let row = media.row(tracks, 0, 0.);
    click(&frame, &row.remove, cx);
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(node)
            .and_then(|entry| entry.media.as_ref())
            .and_then(|media| media.active())
            .is_some_and(|list| list.tracks.len() == 1)
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn hovering_the_list_tracks_the_row_under_the_cursor(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, node) = media_card(cx, add_two_tracks);
    let frame = canvas_frame(&view, cx);
    let (media, tracks) = media_layout(&frame, node);
    let at = |bounds: &gpui_kit::Bounds<f32>| frame.window_rect(*bounds).center();
    cx.simulate_mouse_move(
        at(&media.row(tracks, 0, 0.).bounds),
        None,
        Modifiers::default(),
    );
    assert_eq!(
        hovered_media(&view, cx),
        Some((node, MediaControl::Row { index: 0 }))
    );
    cx.simulate_mouse_move(
        at(&media.row(tracks, 1, 0.).bounds),
        None,
        Modifiers::default(),
    );
    assert_eq!(
        hovered_media(&view, cx),
        Some((node, MediaControl::Row { index: 1 }))
    );
    // Off the card the hover clears: nothing stays highlighted. The move
    // must land on the canvas itself (a window corner belongs to other
    // chrome, whose move events never reach the canvas handler).
    let off_card = frame.bounds.origin + point(px(40.), px(500.));
    cx.simulate_mouse_move(off_card, None, Modifiers::default());
    assert_eq!(hovered_media(&view, cx), None);
    finish_service(runtime);
}

/// The list window keeps its wheel: rows scroll (the offset lands in the
/// shell's media scroll map) and the camera never moves. Where everything
/// fits, the same wheel reaches the canvas's own pan policy instead.
#[gpui_kit::test]
fn the_media_list_wheel_scrolls_rows_and_leaves_the_camera_alone(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime, _) = media_card(cx, |_, _, _| {});
    view.update(cx, |shell, cx| {
        shell.graph_view.camera = Camera {
            pan_x: 100.,
            pan_y: 80.,
            zoom: 0.89,
            adjusted: true,
        };
        cx.notify();
    });
    settle_panels(cx);
    // Six tracks: one whole row hides behind the fixed window.
    let long = add_media_node(&view, cx);
    place_at(&view, cx, long, 700., 400.);
    view.update(cx, |shell, cx| {
        let track = |index: usize| Track {
            path: Path::new("C:/media").join(format!("t{index}.wav")),
            title: format!("t{index}"),
            duration_secs: None,
        };
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::EditGraph(GraphEdit::EditMedia {
                node: long,
                edit: MediaEdit::AddTracks {
                    playlist: 0,
                    tracks: (0..6).map(track).collect(),
                    at: None,
                },
            }));
        });
    });
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(long)
            .and_then(|entry| entry.media.as_ref())
            .and_then(|media| media.active())
            .is_some_and(|list| list.tracks.len() == 6)
    });
    let before = canvas_frame(&view, cx);
    let (media, _) = media_layout(&before, long);
    // Wheel down (negative y): at offset 0 a wheel-up is consumed with
    // nothing to scroll, the same convention the application rows use.
    cx.simulate_event(ScrollWheelEvent {
        position: before.window_rect(media.list).center(),
        delta: ScrollDelta::Lines(point(0., -1.)),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
    });
    let after = canvas_frame(&view, cx);
    assert_close(after.camera.zoom, 0.89);
    assert_close(after.camera.pan_x, before.camera.pan_x);
    assert_close(after.camera.pan_y, before.camera.pan_y);
    let offset = view.update(cx, |shell, _| {
        shell.graph_view.media_scroll.snapshot().get(&long).copied()
    });
    assert!(offset.is_some_and(|value| value > 0.), "the list scrolled");

    // A second card whose list fits: the same wheel pans the canvas.
    let short = add_media_node(&view, cx);
    place_at(&view, cx, short, 1100., 400.);
    add_two_tracks(&view, cx, short);
    let before = canvas_frame(&view, cx);
    let (media, _) = media_layout(&before, short);
    cx.simulate_event(ScrollWheelEvent {
        position: before.window_rect(media.list).center(),
        delta: ScrollDelta::Lines(point(0., -1.)),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
    });
    let after = canvas_frame(&view, cx);
    let moved = (after.camera.pan_x - before.camera.pan_x).abs() > 0.01
        || (after.camera.pan_y - before.camera.pan_y).abs() > 0.01
        || (after.camera.zoom - before.camera.zoom).abs() > 0.001;
    assert!(moved, "a list that fits must leave the wheel to the canvas");
    let offset = view.update(cx, |shell, _| {
        shell
            .graph_view
            .media_scroll
            .snapshot()
            .get(&short)
            .copied()
    });
    assert_eq!(offset, None);
    finish_service(runtime);
}
