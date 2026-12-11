//! The media card's drag-sort hot layer: the drop indicator, the list
//! window's outline and the ghost row render through a real window, and the
//! edge auto-scroll advances the list offset while the dragged pointer
//! rests at the window's edge.

use super::*;

use crate::service::{AppRequest, GraphEdit, MediaEdit, ServiceRuntime, Track};
use crate::ui::pages::graph::graph_canvas::MediaLayout;
use crate::ui::pages::graph::media_card::{self, insert_index};
use crate::ui::pages::graph::media_drag;
use moiren_core::graph::NodeKind;
use std::path::Path;
use std::time::{Duration, Instant};

/// A media card alone on a clear canvas with seven tracks in its list
/// (two rows past the fixed window, so the list can scroll and rows exist
/// to drag onto).
fn media_card(
    cx: &mut gpui_kit::TestAppContext,
) -> (
    Entity<StudioShell>,
    &mut gpui_kit::VisualTestContext,
    ServiceRuntime,
    moiren_core::graph::NodeId,
) {
    stocked_media_card(cx, 7)
}

/// The same card with `tracks` tracks.
fn stocked_media_card(
    cx: &mut gpui_kit::TestAppContext,
    tracks: usize,
) -> (
    Entity<StudioShell>,
    &mut gpui_kit::VisualTestContext,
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
            state.dispatch(AppRequest::EditGraph(GraphEdit::EditMedia {
                node,
                edit: MediaEdit::AddTracks {
                    playlist: 0,
                    tracks: (0..tracks).map(track).collect(),
                    at: None,
                },
            }));
        });
    });
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(node)
            .and_then(|entry| entry.media.as_ref())
            .and_then(|media| media.active())
            .is_some_and(|list| list.tracks.len() == tracks)
    });
    (view, cx, runtime, node)
}

/// The card's projected media layout in the current frame, plus its
/// projected track count (the same number `MediaLayout::row` wants).
fn media_layout(frame: &CanvasFrame, node: moiren_core::graph::NodeId) -> (MediaLayout, usize) {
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

/// Arms a moved reorder gesture whose pointer rests at an unscaled `y` px
/// inside the list window (horizontally centered), the way a real drag
/// leaves it after the threshold.
fn arm_gesture(
    view: &Entity<StudioShell>,
    cx: &mut gpui_kit::VisualTestContext,
    frame: &CanvasFrame,
    node: moiren_core::graph::NodeId,
    y_in_list: f32,
    insert_at: usize,
) -> Point<Pixels> {
    let (media, _) = media_layout(frame, node);
    let list = frame.window_rect(media.list);
    let pointer = point(list.center().x, list.origin.y + px(y_in_list * media.scale));
    view.update(cx, |shell, cx| {
        shell.graph_gestures.media = Some(media_card::Gesture {
            node,
            from: 0,
            anchor: pointer,
            moved: true,
            insert_at,
            pointer,
            tick: None,
        });
        cx.notify();
    });
    pointer
}

/// Pumps `frames` display frames of `frame` each with the gesture's pointer
/// where it is: right before every pump the gesture's clock is set back one
/// frame, so that pump sees exactly this much elapsed time (plus its own
/// run time). The window's frame loop may pump in between these calls, on
/// real time, so the helper reports what these pumps themselves moved.
fn pump_frames(
    view: &Entity<StudioShell>,
    cx: &mut gpui_kit::VisualTestContext,
    node: moiren_core::graph::NodeId,
    frame: Duration,
    frames: usize,
) -> Vec<f32> {
    let mut steps = Vec::new();
    for _ in 0..frames {
        view.update(cx, |shell, cx| {
            let before = shell.graph_view.media_scroll.get(node);
            let tick = Instant::now()
                .checked_sub(frame)
                .expect("a frame ago exists");
            if let Some(gesture) = shell.graph_gestures.media.as_mut() {
                gesture.tick = Some(tick);
            }
            media_drag::pump(shell, cx);
            steps.push(shell.graph_view.media_scroll.get(node) - before);
        });
    }
    steps
}

#[gpui_kit::test]
fn the_drag_visuals_render_for_a_moved_gesture(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, node) = media_card(cx);
    let frame = canvas_frame(&view, cx);
    // A real boundary: row 3's upper edge draws the indicator line beside
    // the outline and the ghost.
    arm_gesture(&view, cx, &frame, node, 24., 3);
    render(cx);
    // The dragged row's own upper edge (from == 0) draws no line, but the
    // outline and the ghost still render.
    view.update(cx, |shell, cx| {
        let mut gesture = shell.graph_gestures.media.expect("the gesture is armed");
        gesture.insert_at = 0;
        shell.graph_gestures.media = Some(gesture);
        cx.notify();
    });
    render(cx);
    finish_service(runtime);
}

/// A pointer resting just inside the window's bottom edge drags the offset
/// down to the scroll limit and no further, and the drop boundary follows
/// the scrolled content.
#[gpui_kit::test]
fn resting_the_dragged_pointer_at_the_bottom_edge_scrolls_the_list(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime, node) = media_card(cx);
    let frame = canvas_frame(&view, cx);
    let (media, tracks) = media_layout(&frame, node);
    let limit = media.scroll_limit(tracks);
    // Two px above the window's bottom edge: inside the edge band.
    let pointer = arm_gesture(&view, cx, &frame, node, 5. * 24. - 2., 4);
    let local = frame.local_position((f32::from(pointer.x), f32::from(pointer.y)));
    let y = (local.1 - media.list.origin.y) / media.scale;
    // A gesture with no clock only starts it: nothing moves on that pump.
    view.update(cx, |shell, cx| {
        if let Some(gesture) = shell.graph_gestures.media.as_mut() {
            gesture.tick = None;
        }
        assert!(
            !media_drag::pump(shell, cx),
            "the pump without a clock only starts it"
        );
        assert!(!shell.graph_view.media_scroll.snapshot().contains_key(&node));
        assert!(
            shell
                .graph_gestures
                .media
                .as_ref()
                .is_some_and(|gesture| gesture.tick.is_some()),
            "the clock is running now"
        );
    });
    // Four seconds of 240 Hz frames: far past the end of a two-row range.
    // Every step moves down, and the list rests at its limit.
    let steps = pump_frames(&view, cx, node, Duration::from_secs_f64(1. / 240.), 960);
    assert!(
        steps.iter().all(|step| *step >= 0.),
        "the offset only grows: {steps:?}"
    );
    view.read_with(cx, |shell, _| {
        let last = shell.graph_view.media_scroll.get(node);
        assert!(
            (last - limit).abs() < 1e-3,
            "the offset rests at the scroll limit: {last} vs {limit}"
        );
        let gesture = shell.graph_gestures.media.as_ref().expect("still dragging");
        assert_eq!(
            gesture.insert_at,
            insert_index(y, last, tracks),
            "the boundary is the one the scrolled content spells"
        );
    });
    finish_service(runtime);
}

/// The auto-scroll advances by time, not by frames: the same quarter of a
/// second carries the list as far on a 60 Hz display as on a 240 Hz one.
#[gpui_kit::test]
fn the_edge_scroll_covers_the_same_ground_at_every_refresh_rate(cx: &mut gpui_kit::TestAppContext) {
    // Twenty tracks: a range no pass here comes near, so nothing clamps.
    let (view, cx, runtime, node) = stocked_media_card(cx, 20);
    let frame = canvas_frame(&view, cx);
    // Two px inside the bottom edge band: 100 unscaled px per second.
    arm_gesture(&view, cx, &frame, node, 5. * 24. - 2., 4);
    // A quarter of a second is fifteen frames at 60 Hz, sixty at 240 Hz.
    let at_60hz: f32 = pump_frames(&view, cx, node, Duration::from_secs_f64(1. / 60.), 15)
        .iter()
        .sum();
    let at_240hz: f32 = pump_frames(&view, cx, node, Duration::from_secs_f64(1. / 240.), 60)
        .iter()
        .sum();
    // 25 px either way. A fixed step per frame would have covered four
    // times as much at 240 Hz.
    assert!(
        (at_60hz - 25.).abs() < 0.5,
        "60 Hz covered {at_60hz} px in a quarter second"
    );
    assert!(
        (at_240hz - 25.).abs() < 0.5,
        "240 Hz covered {at_240hz} px in a quarter second"
    );
    finish_service(runtime);
}

/// A pointer in the window's middle holds the list still, and with no
/// gesture at all the pump has nothing to do.
#[gpui_kit::test]
fn a_pointer_in_the_window_middle_and_no_gesture_leave_the_scroll_alone(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime, node) = media_card(cx);
    let frame = canvas_frame(&view, cx);
    let (media, _) = media_layout(&frame, node);
    let list = frame.window_rect(media.list);
    let pointer = point(list.center().x, list.origin.y + px(2.5 * 24. * media.scale));
    view.update(cx, |shell, cx| {
        shell.graph_gestures.media = Some(media_card::Gesture {
            node,
            from: 0,
            anchor: pointer,
            moved: true,
            insert_at: 4,
            pointer,
            tick: None,
        });
        cx.notify();
    });
    for _ in 0..4 {
        view.update(cx, |shell, cx| {
            assert!(
                !media_drag::pump(shell, cx),
                "the middle of the window holds still"
            );
        });
    }
    view.read_with(cx, |shell, _| {
        assert!(
            !shell.graph_view.media_scroll.snapshot().contains_key(&node),
            "the middle pointer scrolls nothing"
        );
        assert_eq!(
            shell
                .graph_gestures
                .media
                .as_ref()
                .map(|gesture| gesture.insert_at),
            Some(4),
            "the drop boundary stays where the pointer put it"
        );
        assert!(
            shell
                .graph_gestures
                .media
                .as_ref()
                .is_some_and(|gesture| gesture.tick.is_none()),
            "off the edge bands the clock is not left running"
        );
    });
    // Without a gesture the pump is a no-op.
    view.update(cx, |shell, cx| {
        shell.graph_gestures.media = None;
        assert!(!media_drag::pump(shell, cx));
    });
    view.read_with(cx, |shell, _| {
        assert!(!shell.graph_view.media_scroll.snapshot().contains_key(&node));
    });
    finish_service(runtime);
}
