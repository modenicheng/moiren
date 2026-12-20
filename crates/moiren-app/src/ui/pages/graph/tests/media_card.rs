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

/// Clearing takes the two-step confirmation end to end: the first press
/// only arms (the list stands), and a press past the dead zone — the
/// arming time rewound, the seek throttle test's move — empties the list.
#[gpui_kit::test]
fn confirming_the_clear_empties_the_media_list(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, node) = media_card(cx, add_two_tracks);
    let frame = canvas_frame(&view, cx);
    let (media, _) = media_layout(&frame, node);
    click(&frame, &media.clear, cx);
    view.update(cx, |shell, _| {
        let confirm = shell
            .graph_view
            .media_clear_confirm
            .as_mut()
            .expect("the first press arms the confirmation");
        confirm.armed_at = std::time::Instant::now() - std::time::Duration::from_secs(1);
    });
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

/// Seven fake tracks: more than the fixed window shows, so the list can
/// scroll and rows past the first five exist to drag onto.
fn add_seven_tracks(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    node: moiren_core::graph::NodeId,
) {
    let track = |index: usize| Track {
        path: Path::new("C:/media").join(format!("t{index}.wav")),
        title: format!("t{index}"),
        duration_secs: None,
    };
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::EditGraph(GraphEdit::EditMedia {
                node,
                edit: MediaEdit::AddTracks {
                    playlist: 0,
                    tracks: (0..7).map(track).collect(),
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
            .is_some_and(|list| list.tracks.len() == 7)
    });
}

fn track_titles(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    node: moiren_core::graph::NodeId,
) -> Vec<String> {
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| state.poll());
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .node(node)
            .and_then(|entry| entry.media.as_ref())
            .and_then(|media| media.active())
            .map(|list| {
                list.tracks
                    .iter()
                    .map(|track| track.title.clone())
                    .collect()
            })
            .unwrap_or_default()
    })
}

fn press(cx: &mut VisualTestContext, position: Point<Pixels>) {
    cx.simulate_mouse_move(position, None, Modifiers::default());
    cx.simulate_mouse_down(position, MouseButton::Left, Modifiers::default());
}

fn drag_to(cx: &mut VisualTestContext, position: Point<Pixels>) {
    cx.simulate_mouse_move(position, Some(MouseButton::Left), Modifiers::default());
}

fn up(cx: &mut VisualTestContext, position: Point<Pixels>) {
    cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());
}

/// The window position a few pixels below row `index`'s midline (the
/// offset is applied in unscaled list coordinates, so the row it lands on
/// does not depend on the fit zoom).
fn below_midline(
    frame: &CanvasFrame,
    media: &crate::ui::pages::graph::graph_canvas::MediaLayout,
    tracks: usize,
    index: usize,
) -> Point<Pixels> {
    let row = frame.window_rect(media.row(tracks, index, 0.).bounds);
    point(row.center().x, row.center().y + px(6. * media.scale))
}

#[gpui_kit::test]
fn dragging_a_row_handle_arms_the_reorder_gesture_and_tracks_the_drop_position(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime, node) = media_card(cx, add_seven_tracks);
    let frame = canvas_frame(&view, cx);
    let (media, tracks) = media_layout(&frame, node);
    let before_camera = frame.camera;
    let position_before = view.update(cx, |shell, _| {
        shell.graph_view.node_positions.get(&node).copied()
    });
    let handle = frame.window_rect(media.row(tracks, 0, 0.).handle).center();
    let drop = below_midline(&frame, &media, tracks, 2);
    press(cx, handle);
    drag_to(cx, drop);
    view.read_with(cx, |shell, _| {
        let gesture = shell
            .graph_gestures
            .media
            .expect("the handle drag arms the media gesture");
        assert!(gesture.moved);
        assert_eq!(gesture.from, 0);
        // Below row 2's midline the boundary is row 3's upper edge: the
        // track lands between t2 and t3, where the drop line is drawn.
        assert_eq!(gesture.insert_at, 3);
        assert!(shell.graph_gestures.node_drag.is_none());
        assert!(shell.graph_gestures.pan_grab.is_none());
        assert!(shell.graph_gestures.selection_drag.is_none());
        assert!(shell.graph_gestures.connection_drag.is_none());
    });
    let after = canvas_frame(&view, cx);
    assert_eq!(after.camera, before_camera);
    assert_eq!(
        view.update(cx, |shell, _| shell
            .graph_view
            .node_positions
            .get(&node)
            .copied()),
        position_before
    );
    finish_service(runtime);
}

#[gpui_kit::test]
fn releasing_the_reorder_drag_moves_the_track_once_and_undo_restores_the_order(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime, node) = media_card(cx, add_seven_tracks);
    let frame = canvas_frame(&view, cx);
    let (media, tracks) = media_layout(&frame, node);
    let handle = frame.window_rect(media.row(tracks, 0, 0.).handle).center();
    let drop = below_midline(&frame, &media, tracks, 2);
    press(cx, handle);
    drag_to(cx, drop);
    up(cx, drop);
    let moved = ["t1", "t2", "t0", "t3", "t4", "t5", "t6"];
    let original: Vec<String> = (0..7).map(|index| format!("t{index}")).collect();
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(node)
            .and_then(|entry| entry.media.as_ref())
            .and_then(|media| media.active())
            .is_some_and(|list| {
                let titles = list
                    .tracks
                    .iter()
                    .map(|t| t.title.as_str())
                    .collect::<Vec<_>>();
                titles == moved
            })
    });
    assert_eq!(track_titles(&view, cx, node), moved);
    view.read_with(cx, |shell, _| {
        assert!(shell.graph_gestures.media.is_none());
    });
    // One step of undo puts the list back the way it was.
    view.update(cx, |shell, cx| {
        shell
            .state
            .update(cx, |state, _| state.dispatch(AppRequest::UndoGraph));
    });
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(node)
            .and_then(|entry| entry.media.as_ref())
            .and_then(|media| media.active())
            .is_some_and(|list| {
                let titles: Vec<String> = list.tracks.iter().map(|t| t.title.clone()).collect();
                titles == original
            })
    });
    finish_service(runtime);
}

/// The window position inside row `index`'s lower half, far enough from
/// the midline to clear the drag threshold at any zoom (the offset is in
/// unscaled list coordinates).
fn lower_half(
    frame: &CanvasFrame,
    media: &crate::ui::pages::graph::graph_canvas::MediaLayout,
    tracks: usize,
    index: usize,
) -> Point<Pixels> {
    let row = frame.window_rect(media.row(tracks, index, 0.).bounds);
    point(row.center().x, row.center().y + px(8. * media.scale))
}

/// The window position inside row `index`'s upper half (see
/// [`lower_half`]).
fn upper_half(
    frame: &CanvasFrame,
    media: &crate::ui::pages::graph::graph_canvas::MediaLayout,
    tracks: usize,
    index: usize,
) -> Point<Pixels> {
    let row = frame.window_rect(media.row(tracks, index, 0.).bounds);
    point(row.center().x, row.center().y - px(8. * media.scale))
}

/// Presses row `from`'s handle, drags to `target` and releases. Returns the
/// list's titles as soon as they leave their original order, or — for a
/// drop that is no move — after a bounded number of polls.
fn drag_row(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    node: moiren_core::graph::NodeId,
    from: usize,
    target: Point<Pixels>,
) -> Vec<String> {
    let original = track_titles(view, cx, node);
    let frame = canvas_frame(view, cx);
    let (media, tracks) = media_layout(&frame, node);
    let handle = frame
        .window_rect(media.row(tracks, from, 0.).handle)
        .center();
    press(cx, handle);
    drag_to(cx, target);
    up(cx, target);
    for _ in 0..20 {
        let titles = track_titles(view, cx, node);
        if titles != original {
            return titles;
        }
    }
    track_titles(view, cx, node)
}

/// A row splits at its midline: the lower half of the next row puts the
/// dragged track right below it — exactly one slot down, which a
/// "the pointer's row is the boundary" rule cannot express.
#[gpui_kit::test]
fn a_row_dropped_in_its_neighbours_lower_half_moves_down_one_slot(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime, node) = media_card(cx, add_seven_tracks);
    let frame = canvas_frame(&view, cx);
    let (media, tracks) = media_layout(&frame, node);
    let titles = drag_row(&view, cx, node, 0, lower_half(&frame, &media, tracks, 1));
    assert_eq!(titles, ["t1", "t0", "t2", "t3", "t4", "t5", "t6"]);
    finish_service(runtime);
}

#[gpui_kit::test]
fn a_row_dropped_in_its_neighbours_upper_half_moves_up_one_slot(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, node) = media_card(cx, add_seven_tracks);
    let frame = canvas_frame(&view, cx);
    let (media, tracks) = media_layout(&frame, node);
    let titles = drag_row(&view, cx, node, 2, upper_half(&frame, &media, tracks, 1));
    assert_eq!(titles, ["t0", "t2", "t1", "t3", "t4", "t5", "t6"]);
    finish_service(runtime);
}

#[gpui_kit::test]
fn a_row_dropped_below_the_list_window_moves_to_the_end(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, node) = media_card(cx, add_seven_tracks);
    let frame = canvas_frame(&view, cx);
    let (media, _) = media_layout(&frame, node);
    let list = frame.window_rect(media.list);
    let titles = drag_row(
        &view,
        cx,
        node,
        0,
        point(list.center().x, list.bottom() + px(10.)),
    );
    assert_eq!(titles, ["t1", "t2", "t3", "t4", "t5", "t6", "t0"]);
    finish_service(runtime);
}

#[gpui_kit::test]
fn a_row_dropped_anywhere_on_its_own_slot_leaves_the_list_alone(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, node) = media_card(cx, add_seven_tracks);
    let frame = canvas_frame(&view, cx);
    let (media, tracks) = media_layout(&frame, node);
    let handle = frame.window_rect(media.row(tracks, 0, 0.).handle).center();
    let drop = lower_half(&frame, &media, tracks, 0);
    press(cx, handle);
    drag_to(cx, drop);
    view.read_with(cx, |shell, _| {
        let gesture = shell.graph_gestures.media.expect("the drag is armed");
        assert!(gesture.moved);
        // The own slot's lower edge: still the original position.
        assert_eq!(gesture.insert_at, 1);
    });
    up(cx, drop);
    let titles = ["t0", "t1", "t2", "t3", "t4", "t5", "t6"];
    for _ in 0..5 {
        assert_eq!(track_titles(&view, cx, node), titles);
    }
    finish_service(runtime);
}

#[gpui_kit::test]
fn releasing_a_handle_press_before_the_drag_threshold_changes_nothing(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime, node) = media_card(cx, add_seven_tracks);
    let frame = canvas_frame(&view, cx);
    let (media, tracks) = media_layout(&frame, node);
    let handle = frame.window_rect(media.row(tracks, 0, 0.).handle).center();
    let near = point(handle.x + px(2.), handle.y);
    press(cx, handle);
    view.read_with(cx, |shell, _| {
        let gesture = shell
            .graph_gestures
            .media
            .as_ref()
            .expect("the press arms the gesture");
        assert!(!gesture.moved);
        assert_eq!(gesture.insert_at, gesture.from);
    });
    drag_to(cx, near);
    up(cx, near);
    view.read_with(cx, |shell, _| {
        assert!(shell.graph_gestures.media.is_none());
    });
    let original: Vec<String> = (0..7).map(|index| format!("t{index}")).collect();
    assert_eq!(track_titles(&view, cx, node), original);
    finish_service(runtime);
}

#[gpui_kit::test]
fn escape_cancels_the_reorder_drag_without_touching_the_list(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, node) = media_card(cx, add_seven_tracks);
    let frame = canvas_frame(&view, cx);
    let (media, tracks) = media_layout(&frame, node);
    let handle = frame.window_rect(media.row(tracks, 0, 0.).handle).center();
    let drop = below_midline(&frame, &media, tracks, 2);
    press(cx, handle);
    drag_to(cx, drop);
    cx.simulate_keystrokes("escape");
    view.read_with(cx, |shell, _| {
        assert!(shell.graph_gestures.media.is_none());
    });
    // The late release finds no gesture and dispatches nothing.
    up(cx, drop);
    let original: Vec<String> = (0..7).map(|index| format!("t{index}")).collect();
    assert_eq!(track_titles(&view, cx, node), original);
    finish_service(runtime);
}

#[gpui_kit::test]
fn the_pressed_handle_index_follows_the_list_scroll(cx: &mut gpui_kit::TestAppContext) {
    use crate::ui::theme::card::MEDIA_ROW_H;
    let (view, cx, runtime, node) = media_card(cx, add_seven_tracks);
    view.update(cx, |shell, cx| {
        shell.graph_view.media_scroll.set(node, MEDIA_ROW_H);
        cx.notify();
    });
    let frame = canvas_frame(&view, cx);
    let (media, tracks) = media_layout(&frame, node);
    // One row scrolled away: the window's first slot shows track 1, whose
    // handle now sits exactly where row 0's used to.
    let handle = frame
        .window_rect(media.row(tracks, 1, MEDIA_ROW_H).handle)
        .center();
    press(cx, handle);
    view.read_with(cx, |shell, _| {
        let gesture = shell
            .graph_gestures
            .media
            .as_ref()
            .expect("the press arms the gesture");
        assert_eq!(gesture.from, 1);
        assert_eq!(gesture.insert_at, 1);
    });
    up(cx, handle);
    finish_service(runtime);
}

#[gpui_kit::test]
fn the_list_wheel_yields_while_the_reorder_drag_is_under_way(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, node) = media_card(cx, add_seven_tracks);
    let frame = canvas_frame(&view, cx);
    let (media, tracks) = media_layout(&frame, node);
    let before_camera = frame.camera;
    let handle = frame.window_rect(media.row(tracks, 0, 0.).handle).center();
    let drop = below_midline(&frame, &media, tracks, 2);
    press(cx, handle);
    drag_to(cx, drop);
    cx.simulate_event(ScrollWheelEvent {
        position: frame.window_rect(media.list).center(),
        delta: ScrollDelta::Lines(point(0., -1.)),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
    });
    let after = canvas_frame(&view, cx);
    assert_eq!(after.camera, before_camera);
    view.read_with(cx, |shell, _| {
        assert!(
            shell
                .graph_gestures
                .media
                .as_ref()
                .is_some_and(|gesture| gesture.moved),
            "the wheel does not end the drag"
        );
        assert!(
            !shell.graph_view.media_scroll.snapshot().contains_key(&node),
            "the list does not scroll under a drag either"
        );
    });
    up(cx, drop);
    finish_service(runtime);
}

#[test]
fn insert_index_splits_each_row_at_its_midline_and_clamps_past_the_window() {
    use crate::ui::pages::graph::media::card::insert_index;
    let row = crate::ui::theme::card::MEDIA_ROW_H;
    // At or above a row's midline the boundary is its upper edge.
    assert_eq!(insert_index(row / 2., 0., 7), 0);
    assert_eq!(insert_index(1.5 * row, 0., 7), 1);
    assert_eq!(insert_index(2.5 * row, 0., 7), 2);
    // Below it the boundary is the next row's upper edge.
    assert_eq!(insert_index(2.5 * row + 6., 0., 7), 3);
    assert_eq!(insert_index(3. * row, 0., 7), 3);
    assert_eq!(insert_index(4.75 * row, 0., 7), 5);
    // Scroll shifts the window over the list, not the boundary rule.
    assert_eq!(insert_index(1., row, 7), 1);
    assert_eq!(insert_index(2.5 * row, row, 7), 3);
    assert_eq!(insert_index(2.5 * row + 6., row, 7), 4);
    // The peeked half-row below the whole rows is still inside the window:
    // it is row 5's upper half, so every point in it lands on boundary 5.
    assert_eq!(insert_index(5. * row + 1., 0., 7), 5);
    assert_eq!(insert_index(5.5 * row, 0., 7), 5);
    // Past the window's edges the value clamps.
    assert_eq!(insert_index(-1., 0., 7), 0);
    assert_eq!(insert_index(5.5 * row + 1., 0., 7), 7);
    // An empty list has the single boundary.
    assert_eq!(insert_index(2. * row, 0., 0), 0);
    assert_eq!(insert_index(-4., 0., 0), 0);
}

#[test]
fn move_target_counts_the_shortened_list_and_skips_the_own_slot() {
    use crate::ui::pages::graph::media::card::move_target;
    // A drop on the dragged row's own slot — either edge of it — is no
    // move at all.
    assert_eq!(move_target(2, 2), None);
    assert_eq!(move_target(3, 2), None);
    // Above the source the boundary counts the same in both lists.
    assert_eq!(move_target(1, 2), Some(1));
    assert_eq!(move_target(0, 2), Some(0));
    // Below it the list without the dragged row is one boundary shorter,
    // so "one row down" is the boundary right behind the own slot's.
    assert_eq!(move_target(4, 2), Some(3));
    assert_eq!(move_target(7, 2), Some(6));
}

#[gpui_kit::test]
fn dragging_a_row_body_or_the_card_title_keeps_the_old_behaviors(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime, node) = media_card(cx, add_seven_tracks);
    let frame = canvas_frame(&view, cx);
    let (media, tracks) = media_layout(&frame, node);
    // The row body is a plain click target: dragging it arms no reorder
    // gesture and no card drag either.
    let body = frame.window_rect(media.row(tracks, 0, 0.).bounds).center();
    let away = point(body.x, body.y - px(40.));
    press(cx, body);
    drag_to(cx, away);
    view.read_with(cx, |shell, _| {
        assert!(shell.graph_gestures.media.is_none());
        assert!(shell.graph_gestures.node_drag.is_none());
    });
    up(cx, away);
    // Pressing the card's title still drags the card itself.
    let index = frame
        .world
        .nodes
        .iter()
        .position(|card| card.node_id == Some(node))
        .expect("media card in the frame");
    let title = frame.window_rect(frame.nodes[index].header).center();
    let moved_to = point(title.x + px(30.), title.y - px(20.));
    press(cx, title);
    drag_to(cx, moved_to);
    view.read_with(cx, |shell, _| {
        assert!(shell.graph_gestures.node_drag.is_some());
        assert!(shell.graph_gestures.media.is_none());
    });
    up(cx, moved_to);
    let position = view.update(cx, |shell, _| {
        shell.graph_view.node_positions.get(&node).copied()
    });
    assert_ne!(position, Some((700., 400.)), "the card moved");
    finish_service(runtime);
}
