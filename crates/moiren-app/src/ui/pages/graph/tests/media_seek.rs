//! The media card's waveform scrub: a click seeks once to the pressed
//! position, a drag scrubs with the throttle pacing the seeks and the
//! release settling the final one, Escape cancels without seeking, a
//! missing track length arms nothing, and the strip's hot-layer states
//! (fill with and without a reading or peaks, hover cursor, drag preview,
//! fill under a later card that covers the list alone) render without
//! panicking.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use super::*;
use crate::service::{
    AnalysisCache, AppRequest, MediaAction, MediaCard, MediaPhase, MediaSnapshot, ServiceRuntime,
    Track, WAVE_COLUMNS,
};
use crate::ui::pages::graph::graph_canvas::{MediaControl, MediaLayout};
use crate::ui::pages::graph::media_live;
use crate::ui::pages::graph::media_seek;
use moiren_core::graph::NodeKind;

/// Two fake tracks land in the node's active list, so the card projects
/// its console with real rows around the waveform strip.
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
            state.dispatch(AppRequest::EditGraph(
                crate::service::GraphEdit::EditMedia {
                    node,
                    edit: crate::service::MediaEdit::AddTracks {
                        playlist: 0,
                        tracks: vec![track("alpha"), track("beta")],
                        at: None,
                    },
                },
            ));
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

/// A media card parked at an explicit spot, clear of every other card, so
/// the pointer events below always land on its own waveform strip.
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

/// A media card alone on a clear canvas with two tracks, its service left
/// running so the presses below land in the test dispatch ledger.
fn media_card(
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
    add_two_tracks(&view, cx, node);
    (view, cx, runtime, node)
}

/// Publishes a playing reading for the node straight into the shell's
/// snapshot, the length the scrub reads once at press. Written without a
/// poll: the gestures below must see exactly this reading, and the running
/// service's own publishes only reach the shell through a poll.
fn craft_duration(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    node: moiren_core::graph::NodeId,
    duration_ms: Option<u32>,
) {
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            let snapshot = Arc::make_mut(&mut state.snapshot);
            snapshot.media.retain(|entry| entry.node != node);
            snapshot.media.push(MediaSnapshot {
                node,
                phase: MediaPhase::Playing,
                current: Some(0),
                position_ms: 61_000,
                duration_ms,
                underruns: 0,
                error: None,
            });
        });
        cx.notify();
    });
}

/// A media card with its service stopped before the crafted reading lands,
/// so the render frames below see it intact.
fn crafted_card(
    cx: &mut gpui_kit::TestAppContext,
    duration_ms: Option<u32>,
) -> (
    Entity<StudioShell>,
    &mut VisualTestContext,
    moiren_core::graph::NodeId,
) {
    let (view, cx, runtime, node) = media_card(cx);
    finish_service(runtime);
    craft_duration(&view, cx, node, duration_ms);
    (view, cx, node)
}

/// A fresh gain card, told apart from any gain the shell's starting graph
/// already holds: `tests::add_node` looks a node up by kind and would
/// return that one.
fn add_gain_card(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
) -> moiren_core::graph::NodeId {
    let ids = |cx: &mut VisualTestContext| {
        view.update(cx, |shell, cx| {
            shell
                .state
                .read(cx)
                .snapshot
                .graph
                .graph
                .nodes()
                .iter()
                .map(|node| node.id())
                .collect::<Vec<_>>()
        })
    };
    let before = ids(cx);
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::EditGraph(crate::service::GraphEdit::AddNode {
                kind: NodeKind::Gain,
                channels: 2,
            }));
        });
    });
    wait_for_graph(view, cx, |snapshot| {
        snapshot.graph.nodes().len() == before.len() + 1
    });
    let after = ids(cx);
    after
        .iter()
        .find(|id| !before.contains(id))
        .copied()
        .expect("the new gain card")
}

/// The seek positions the shell's test ledger recorded, in dispatch order.
fn seeks(view: &Entity<StudioShell>, cx: &mut VisualTestContext) -> Vec<u32> {
    view.update(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .dispatched
            .iter()
            .filter_map(|request| match request {
                AppRequest::MediaTransport {
                    action: MediaAction::Seek { position_ms },
                    ..
                } => Some(*position_ms),
                _ => None,
            })
            .collect()
    })
}

/// The window point at `fraction` across the card's waveform strip,
/// vertically centered.
fn wave_at(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    node: moiren_core::graph::NodeId,
    fraction: f32,
) -> Point<Pixels> {
    let frame = canvas_frame(view, cx);
    let (_, layout) = frame
        .world
        .nodes
        .iter()
        .zip(&frame.nodes)
        .find(|(card, _)| card.node_id == Some(node))
        .expect("the media card is projected");
    let media = layout
        .media
        .as_ref()
        .expect("the media card has a console layout");
    let wave = frame.window_rect(media.wave);
    point(
        px(f32::from(wave.origin.x) + f32::from(wave.size.width) * fraction),
        wave.center().y,
    )
}

/// The card's projected console layout in a published frame.
fn console_in(frame: &CanvasFrame, node: moiren_core::graph::NodeId) -> MediaLayout {
    frame
        .world
        .nodes
        .iter()
        .zip(&frame.nodes)
        .find(|(card, _)| card.node_id == Some(node))
        .and_then(|(_, layout)| layout.media.clone())
        .expect("the media card is projected with a console layout")
}

/// The window point at the center of one of the card's console rects, read
/// off the published frame.
fn console_at(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    node: moiren_core::graph::NodeId,
    pick: fn(&MediaLayout) -> &Bounds<f32>,
) -> Point<Pixels> {
    let frame = canvas_frame(view, cx);
    let (_, layout) = frame
        .world
        .nodes
        .iter()
        .zip(&frame.nodes)
        .find(|(card, _)| card.node_id == Some(node))
        .expect("the media card is projected");
    let media = layout
        .media
        .as_ref()
        .expect("the media card has a console layout");
    frame.window_rect(*pick(media)).center()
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

/// A press on the waveform's midpoint released where it pressed is one
/// click-to-seek: the gesture arms with the snapshot's length and the
/// release dispatches exactly one seek for the pressed fraction.
#[gpui_kit::test]
fn a_click_on_the_wave_seeks_once_to_the_pressed_position(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, node) = media_card(cx);
    craft_duration(&view, cx, node, Some(180_000));
    let center = wave_at(&view, cx, node, 0.5);
    press(cx, center);
    view.read_with(cx, |shell, _| {
        let gesture = shell
            .graph_gestures
            .media_seek
            .as_ref()
            .expect("the press arms the scrub");
        assert_eq!(gesture.node, node);
        assert!(!gesture.moved);
        assert_eq!(gesture.duration_ms, 180_000);
        assert_eq!(gesture.target_ms, 90_000);
    });
    up(cx, center);
    view.read_with(cx, |shell, _| {
        assert!(
            shell.graph_gestures.media_seek.is_none(),
            "the release ends the scrub"
        );
    });
    assert_eq!(seeks(&view, cx), [90_000]);
    finish_service(runtime);
}

/// Holding the wave and dragging left to right scrubs: the canvas's own
/// gestures stay out of the way and the camera holds still, the throttle
/// paces the drag to exactly one seek, and the release sends the final
/// position.
#[gpui_kit::test]
fn a_wave_drag_scrubs_without_the_canvas_gestures_and_releases_one_final_seek(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime, node) = media_card(cx);
    craft_duration(&view, cx, node, Some(180_000));
    let before_camera = canvas_frame(&view, cx).camera;
    let start = wave_at(&view, cx, node, 0.1);
    let mut stops = Vec::new();
    for fraction in [0.3, 0.5, 0.7, 0.9] {
        stops.push(wave_at(&view, cx, node, fraction));
    }
    press(cx, start);
    for stop in &stops[..3] {
        drag_to(cx, *stop);
        view.read_with(cx, |shell, _| {
            let gesture = shell
                .graph_gestures
                .media_seek
                .as_ref()
                .expect("the scrub holds through the drag");
            assert!(gesture.moved);
            assert!(shell.graph_gestures.node_drag.is_none());
            assert!(shell.graph_gestures.pan_grab.is_none());
            assert!(shell.graph_gestures.selection_drag.is_none());
            assert!(shell.graph_gestures.connection_drag.is_none());
        });
    }
    assert_eq!(
        seeks(&view, cx),
        [54_000],
        "the first move sends the throttled preview, the rest wait out the interval"
    );
    let mid_camera = canvas_frame(&view, cx).camera;
    assert_eq!(
        mid_camera, before_camera,
        "the canvas never moves mid-scrub"
    );
    let end = stops[3];
    up(cx, end);
    assert_eq!(seeks(&view, cx), [54_000, 162_000]);
    view.read_with(cx, |shell, _| {
        assert!(shell.graph_gestures.media_seek.is_none());
    });
    assert_eq!(canvas_frame(&view, cx).camera, before_camera);
    finish_service(runtime);
}

/// Rewinding the throttle's clock by a second lets exactly one more seek
/// through on the next move; the move after it waits the interval out
/// again, and the release still settles the final position on its own.
#[gpui_kit::test]
fn rewinding_the_throttle_lets_exactly_one_more_seek_through(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, node) = media_card(cx);
    craft_duration(&view, cx, node, Some(180_000));
    let start = wave_at(&view, cx, node, 0.1);
    let mid = wave_at(&view, cx, node, 0.5);
    let late = wave_at(&view, cx, node, 0.7);
    let later = wave_at(&view, cx, node, 0.8);
    let end = wave_at(&view, cx, node, 0.9);
    press(cx, start);
    drag_to(cx, mid);
    assert_eq!(seeks(&view, cx), [90_000]);
    view.update(cx, |shell, _| {
        let gesture = shell
            .graph_gestures
            .media_seek
            .as_mut()
            .expect("the scrub holds");
        gesture.last_dispatch = Some(Instant::now() - Duration::from_secs(1));
    });
    drag_to(cx, late);
    drag_to(cx, later);
    assert_eq!(
        seeks(&view, cx),
        [90_000, 126_000],
        "the rewound throttle admits one seek, the next move waits again"
    );
    up(cx, end);
    assert_eq!(seeks(&view, cx), [90_000, 126_000, 162_000]);
    finish_service(runtime);
}

/// Escape cancels the scrub without seeking; the late release finds no
/// gesture and dispatches nothing beyond what the drag already sent.
#[gpui_kit::test]
fn escape_cancels_the_scrub_without_seeking(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, node) = media_card(cx);
    craft_duration(&view, cx, node, Some(180_000));
    let start = wave_at(&view, cx, node, 0.1);
    let stop = wave_at(&view, cx, node, 0.5);
    press(cx, start);
    drag_to(cx, stop);
    assert_eq!(seeks(&view, cx), [90_000]);
    cx.simulate_keystrokes("escape");
    view.read_with(cx, |shell, _| {
        assert!(
            shell.graph_gestures.media_seek.is_none(),
            "escape clears the scrub"
        );
    });
    up(cx, stop);
    assert_eq!(seeks(&view, cx), [90_000], "the late release seeks no more");
    finish_service(runtime);
}

/// A press on the strip while the snapshot carries no track length selects
/// the card and arms nothing; its release seeks nowhere.
#[gpui_kit::test]
fn a_press_without_a_track_length_selects_the_card_and_arms_nothing(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime, node) = media_card(cx);
    craft_duration(&view, cx, node, None);
    let center = wave_at(&view, cx, node, 0.5);
    press(cx, center);
    view.read_with(cx, |shell, _| {
        assert!(shell.graph_gestures.media_seek.is_none());
        assert_eq!(
            shell.selection.node,
            Some(node),
            "the card is still selected"
        );
    });
    up(cx, center);
    assert!(seeks(&view, cx).is_empty(), "no length, no seek");
    finish_service(runtime);
}

#[gpui_kit::test]
fn the_wave_paints_a_progress_fill_with_a_reading(cx: &mut gpui_kit::TestAppContext) {
    let (_, cx, _) = crafted_card(cx, Some(180_000));
    render(cx);
}

/// Without a track length the strip keeps its cached base: no fill, no
/// cursor, no panic.
#[gpui_kit::test]
fn a_wave_without_a_track_length_keeps_its_resting_strip(cx: &mut gpui_kit::TestAppContext) {
    let (_, cx, _) = crafted_card(cx, None);
    render(cx);
}

#[gpui_kit::test]
fn hovering_the_wave_paints_the_time_cursor(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, node) = crafted_card(cx, Some(180_000));
    view.update(cx, |shell, cx| {
        shell.graph_view.hovered_media = Some((node, MediaControl::Seek));
        cx.notify();
    });
    render(cx);
}

#[gpui_kit::test]
fn a_scrub_drag_paints_its_target_preview(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, node) = crafted_card(cx, Some(180_000));
    view.update(cx, |shell, cx| {
        shell.graph_gestures.media_seek = Some(media_seek::Gesture {
            node,
            anchor: point(px(0.), px(0.)),
            moved: true,
            target_ms: 90_000,
            duration_ms: 180_000,
            last_dispatch: None,
        });
        cx.notify();
    });
    render(cx);
}

/// A landed analysis paints its peak columns over the strip's fill in
/// every hot-layer state — resting, hovered and mid-scrub. The bars are
/// the painter's own geometry, so the frames only need to draw.
#[gpui_kit::test]
fn analyzed_peaks_render_in_every_wave_state(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, node) = crafted_card(cx, Some(180_000));
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            let snapshot = Arc::make_mut(&mut state.snapshot);
            let graph = Arc::make_mut(&mut snapshot.graph);
            graph.media.retain(|card| card.node != node);
            graph.media.push(MediaCard {
                node,
                phase: MediaPhase::Playing,
                current: Some(0),
                missing: Vec::new(),
                // Built through the service's own constructor: an
                // analysis's identity is private to the service.
                analysis: Some(
                    AnalysisCache::default().insert(
                        PathBuf::from("C:/media/alpha.wav"),
                        None,
                        (0..WAVE_COLUMNS)
                            .map(|index| (index * 7 % 251) as u8)
                            .collect(),
                        None,
                    ),
                ),
            });
        });
        cx.notify();
    });
    render(cx);
    render(cx);
    view.update(cx, |shell, cx| {
        shell.graph_view.hovered_media = Some((node, MediaControl::Seek));
        cx.notify();
    });
    render(cx);
    view.update(cx, |shell, cx| {
        shell.graph_view.hovered_media = None;
        shell.graph_gestures.media_seek = Some(media_seek::Gesture {
            node,
            anchor: point(px(0.), px(0.)),
            moved: true,
            target_ms: 54_000,
            duration_ms: 180_000,
            last_dispatch: None,
        });
        cx.notify();
    });
    render(cx);
}

/// The time cursor follows the pointer inside the strip: a report there
/// costs a frame even though the hovered control did not change, so the
/// hot layer redraws while the session is otherwise idle. A report inside
/// another control that did not change costs none.
#[gpui_kit::test]
fn a_report_inside_the_wave_costs_a_frame_without_a_control_change(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, node) = crafted_card(cx, Some(180_000));
    let early = wave_at(&view, cx, node, 0.2);
    let late = wave_at(&view, cx, node, 0.8);
    let title_a = console_at(&view, cx, node, |layout| &layout.title.bounds);
    let title_b = title_a + point(px(1.), px(1.));
    let frames = Rc::new(Cell::new(0usize));
    cx.update(|_, cx| {
        cx.observe(&view, {
            let frames = Rc::clone(&frames);
            move |_, _| frames.set(frames.get() + 1)
        })
        .detach();
    });
    // Baseline: inside the identity block a jitter is no change at all.
    cx.simulate_mouse_move(title_a, None, Modifiers::default());
    render(cx);
    let before = frames.get();
    cx.simulate_mouse_move(title_b, None, Modifiers::default());
    assert_eq!(
        frames.get(),
        before,
        "a jitter inside the same control costs no frame"
    );

    cx.simulate_mouse_move(early, None, Modifiers::default());
    render(cx);
    view.read_with(cx, |shell, _| {
        assert_eq!(
            shell.graph_view.hovered_media,
            Some((node, MediaControl::Seek)),
            "the pointer rests on the strip"
        );
    });
    let before = frames.get();
    cx.simulate_mouse_move(late, None, Modifiers::default());
    assert!(
        frames.get() > before,
        "a report inside the strip costs a frame: the cursor follows the pointer"
    );
}

/// A card drag carries the console's live content with it: the clock, the
/// waveform fill and the playing bars keep painting at the card's live
/// position, frame after frame, instead of blanking for the drag's
/// duration. At rest the drag path stays out of the count.
#[gpui_kit::test]
fn a_card_drag_keeps_painting_the_console_readouts(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, node) = crafted_card(cx, Some(180_000));
    render(cx);
    let at_rest = media_live::dragged_readout_frames();
    let frame = canvas_frame(&view, cx);
    let index = frame
        .world
        .nodes
        .iter()
        .position(|card| card.node_id == Some(node))
        .expect("the media card is projected");
    let header = frame.window_rect(frame.nodes[index].header).center();
    let moved = header + point(px(30.), px(-20.));
    press(cx, header);
    drag_to(cx, moved);
    view.read_with(cx, |shell, _| {
        assert!(
            shell.graph_gestures.node_drag.is_some(),
            "the card is being dragged"
        );
    });
    render(cx);
    render(cx);
    let during = media_live::dragged_readout_frames();
    assert!(
        during >= at_rest + 2,
        "every drag frame paints the readouts at the card's live position: {at_rest} -> {during}"
    );
    up(cx, moved);
    view.read_with(cx, |shell, _| {
        assert!(shell.graph_gestures.node_drag.is_none(), "the drag ended");
    });
}

/// A later card lying over a media card's list window, but not over its
/// waveform strip, blanks only what it covers: the strip keeps painting its
/// fill down to the later card's top edge. The covering footprint is pinned
/// first, so the test cannot pass by missing the geometry it means to
/// exercise.
#[gpui_kit::test]
fn a_later_card_over_the_list_alone_keeps_the_wave_painting(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, node) = media_card(cx);
    let later = add_gain_card(&view, cx);
    // Wired after the media card: the frame orders cards topologically, and
    // a successor is always the later card.
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            let candidate = &state.snapshot.graph.graph;
            let source = candidate
                .get_node(node)
                .expect("the media card is in the candidate")
                .outputs()[0]
                .id();
            let destination = candidate
                .get_node(later)
                .expect("the gain card is in the candidate")
                .inputs()[0]
                .id();
            state.dispatch(AppRequest::EditGraph(crate::service::GraphEdit::Connect {
                source,
                destination,
            }));
        });
    });
    wait_for_graph(&view, cx, |snapshot| {
        snapshot
            .graph
            .edges()
            .iter()
            .any(|edge| edge.src() == node && edge.dst() == later)
    });
    // Parked across the list window, in world units: its top edge inside
    // the gap under the strip, which is one SPACE_2 (8) tall, so it misses
    // the strip by 2.
    let frame = canvas_frame(&view, cx);
    let list = console_in(&frame, node).list.origin;
    let (list_x, list_y) = frame.camera.canvas_to_world((list.x, list.y));
    place_at(&view, cx, later, list_x + 40., list_y - 6.);
    let frame = canvas_frame(&view, cx);
    let media = console_in(&frame, node);
    let index_of = |id| {
        frame
            .world
            .nodes
            .iter()
            .position(|card| card.node_id == Some(id))
            .expect("both cards are projected")
    };
    let (first, second) = (index_of(node), index_of(later));
    assert!(
        second > first,
        "the gain card is the later card: {first} vs {second}"
    );
    let covering = frame.nodes[second].card;
    assert!(
        covering.intersects(&media.list),
        "the later card covers the list window: {covering:?}"
    );
    assert!(
        !covering.intersects(&media.wave),
        "the later card leaves the strip clear: {covering:?}"
    );
    // Last, and unpollued: the running service's own publishes would
    // replace the reading with one that has no length.
    finish_service(runtime);
    craft_duration(&view, cx, node, Some(180_000));
    let at_rest = media_live::covered_wave_frames();
    render(cx);
    render(cx);
    let during = media_live::covered_wave_frames();
    assert!(
        during > at_rest,
        "the strip the later card left clear keeps painting: {at_rest} -> {during}"
    );
}

/// A release outside the canvas cancels the scrub: the gesture ends there
/// and the final position is never sent — only the seeks the throttle
/// already dispatched stand. Another button's press while the scrub holds
/// cancels it the same way, and the left release that follows seeks
/// nowhere.
#[gpui_kit::test]
fn a_release_outside_the_canvas_or_another_buttons_press_cancels_the_scrub(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime, node) = media_card(cx);
    craft_duration(&view, cx, node, Some(180_000));
    let start = wave_at(&view, cx, node, 0.1);
    let stop = wave_at(&view, cx, node, 0.5);
    press(cx, start);
    drag_to(cx, stop);
    assert_eq!(seeks(&view, cx), [90_000]);
    let outside = canvas_frame(&view, cx).bounds.origin - point(px(10.), px(10.));
    up(cx, outside);
    view.read_with(cx, |shell, _| {
        assert!(
            shell.graph_gestures.media_seek.is_none(),
            "the release outside the canvas ends the scrub"
        );
    });
    assert_eq!(
        seeks(&view, cx),
        [90_000],
        "a cancelled scrub sends no final seek"
    );

    press(cx, start);
    drag_to(cx, stop);
    assert_eq!(seeks(&view, cx), [90_000, 90_000]);
    cx.simulate_mouse_down(stop, MouseButton::Middle, Modifiers::default());
    view.read_with(cx, |shell, _| {
        assert!(
            shell.graph_gestures.media_seek.is_none(),
            "another button's press cancels the scrub"
        );
    });
    cx.simulate_mouse_up(stop, MouseButton::Middle, Modifiers::default());
    up(cx, stop);
    assert_eq!(
        seeks(&view, cx),
        [90_000, 90_000],
        "the left release after the cancel seeks nowhere"
    );
    finish_service(runtime);
}
