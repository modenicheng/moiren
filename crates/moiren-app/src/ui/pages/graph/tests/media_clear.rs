//! The clear action's two-step confirmation: the first press arms without
//! dispatching, a press inside the dead zone is swallowed with the arming
//! time standing, a press past it dispatches exactly one plain `Clear` and
//! retires the arming, the arming restores itself when its patience runs
//! out (driven through the test clock, never a real sleep), an empty list
//! arms nothing, a switched-away active list retires the arming on the
//! next render, the armed face renders without panicking, and the question
//! it shows fits the clear slot whole at every zoom.

use super::*;
use crate::service::{AppRequest, ServiceRuntime, Track};
use crate::ui::pages::graph::graph_canvas::MediaControl;
use moiren_core::graph::NodeKind;

/// Two fake tracks land in the node's active list, so the clear action has
/// something it may confirm.
fn add_two_tracks(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    node: moiren_core::graph::NodeId,
) {
    let track = |name: &str| Track {
        path: std::path::Path::new("C:/media").join(format!("{name}.wav")),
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
/// the presses below always land on its own clear slot.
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

/// The same rig with the active list left empty: the clear press must keep
/// its old no-op there.
fn empty_card(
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
    (view, cx, runtime, node)
}

/// The window point at the center of the card's clear slot, read off the
/// published frame.
fn clear_at(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    node: moiren_core::graph::NodeId,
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
    frame.window_rect(media.clear).center()
}

fn click(cx: &mut VisualTestContext, position: Point<Pixels>) {
    cx.simulate_click(position, Modifiers::default());
}

/// The card's console layout in the published frame.
fn media_of(
    frame: &CanvasFrame,
    node: moiren_core::graph::NodeId,
) -> crate::ui::pages::graph::graph_canvas::MediaLayout {
    frame
        .world
        .nodes
        .iter()
        .zip(&frame.nodes)
        .find(|(card, _)| card.node_id == Some(node))
        .expect("the media card is projected")
        .1
        .media
        .clone()
        .expect("the media card has a console layout")
}

/// The clear edits the shell's test ledger recorded for `node`, in order.
fn clears(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    node: moiren_core::graph::NodeId,
) -> usize {
    view.update(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .dispatched
            .iter()
            .filter(|request| {
                matches!(
                    request,
                    AppRequest::EditGraph(crate::service::GraphEdit::EditMedia {
                        node: cleared,
                        edit: crate::service::MediaEdit::Clear { .. },
                    }) if *cleared == node
                )
            })
            .count()
    })
}

/// The armed confirmation's identity: its card, its active playlist's id
/// and its arming time; `None` when at rest.
fn armed(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
) -> Option<(moiren_core::graph::NodeId, u64, Instant)> {
    view.read_with(cx, |shell, _| {
        shell
            .graph_view
            .media_clear_confirm
            .map(|confirm| (confirm.node, confirm.playlist, confirm.armed_at))
    })
}

/// The first press on the clear action arms the confirmation and sends
/// nothing: the list is intact and the ledger has no `Clear`.
#[gpui_kit::test]
fn the_first_clear_press_arms_a_confirmation_without_dispatching(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime, node) = media_card(cx);
    let center = clear_at(&view, cx, node);
    click(cx, center);
    view.read_with(cx, |shell, _| {
        let confirm = shell
            .graph_view
            .media_clear_confirm
            .as_ref()
            .expect("the press arms the confirmation");
        assert_eq!(confirm.node, node);
        assert!(
            !confirm.expired(Instant::now()),
            "a fresh arming is not expired"
        );
    });
    let (_, playlist, _) = armed(&view, cx).expect("the arming is recorded");
    assert_eq!(playlist, 0, "the arming names the node's active list id");
    assert_eq!(
        clears(&view, cx, node),
        0,
        "the arming press dispatches nothing"
    );
    finish_service(runtime);
}

/// A second press right after the first falls inside the dead zone: still
/// no dispatch, and the arming time stands so patience keeps running from
/// the first click.
#[gpui_kit::test]
fn a_press_inside_the_dead_zone_is_ignored_and_keeps_the_arming_time(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime, node) = media_card(cx);
    let center = clear_at(&view, cx, node);
    click(cx, center);
    let (_, _, armed_at) = armed(&view, cx).expect("the first press arms");
    click(cx, center);
    let (_, _, armed_again) = armed(&view, cx).expect("the arming survives the dead zone");
    assert_eq!(armed_at, armed_again, "the dead-zone press does not re-arm");
    assert_eq!(
        clears(&view, cx, node),
        0,
        "the dead-zone press dispatches nothing"
    );
    finish_service(runtime);
}

/// Rewinding the arming time past the dead zone (the deterministic move
/// the seek throttle's test uses) lets the next press confirm: exactly one
/// plain `Clear` lands in the ledger and the arming retires.
#[gpui_kit::test]
fn a_press_past_the_dead_zone_confirms_and_dispatches_exactly_one_clear(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime, node) = media_card(cx);
    let center = clear_at(&view, cx, node);
    click(cx, center);
    view.update(cx, |shell, _| {
        let confirm = shell
            .graph_view
            .media_clear_confirm
            .as_mut()
            .expect("the press arms the confirmation");
        confirm.armed_at = Instant::now() - Duration::from_secs(1);
    });
    click(cx, center);
    assert_eq!(
        clears(&view, cx, node),
        1,
        "the confirming press clears once"
    );
    view.read_with(cx, |shell, _| {
        assert!(
            shell.graph_view.media_clear_confirm.is_none(),
            "the confirmation retires after it confirmed"
        );
    });
    finish_service(runtime);
}

/// With no confirming press the arming restores itself: the one-shot
/// patience timer fires (the test clock jumps the three seconds), the
/// stored arming is still the one the task was scheduled for, and the
/// state drops without any press.
#[gpui_kit::test]
fn the_arming_restores_itself_when_its_patience_runs_out(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, node) = media_card(cx);
    let center = clear_at(&view, cx, node);
    click(cx, center);
    assert!(armed(&view, cx).is_some(), "the press arms");
    cx.executor()
        .advance_clock(crate::ui::pages::graph::media::clear::CLEAR_PATIENCE);
    cx.run_until_parked();
    view.read_with(cx, |shell, _| {
        assert!(
            shell.graph_view.media_clear_confirm.is_none(),
            "the patience timer restores the default state"
        );
    });
    assert_eq!(clears(&view, cx, node), 0, "the restore dispatches nothing");
    finish_service(runtime);
}

/// The empty list keeps its old no-op: the press neither arms nor
/// dispatches.
#[gpui_kit::test]
fn a_clear_press_on_an_empty_list_neither_arms_nor_dispatches(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, node) = empty_card(cx);
    let center = clear_at(&view, cx, node);
    click(cx, center);
    view.read_with(cx, |shell, _| {
        assert!(
            shell.graph_view.media_clear_confirm.is_none(),
            "an empty list arms nothing"
        );
    });
    assert_eq!(clears(&view, cx, node), 0);
    finish_service(runtime);
}

/// Switching the active list away invalidates the arming on the next
/// render: the confirmation targets one concrete list id, and the render
/// sync drops it once the card's active list answers to another. The
/// switch alone (dispatch plus poll, no frame) leaves the arming in place.
#[gpui_kit::test]
fn switching_the_active_list_away_retires_the_arming_on_the_next_render(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime, node) = media_card(cx);
    let center = clear_at(&view, cx, node);
    click(cx, center);
    assert!(armed(&view, cx).is_some());
    // A second playlist with one track, then the switch: the active list's
    // id changes from the seeded 0 to the new 1 while the arming still
    // names 0.
    let track = |name: &str| Track {
        path: std::path::Path::new("C:/media").join(format!("{name}.wav")),
        title: name.to_string(),
        duration_secs: None,
    };
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::EditGraph(
                crate::service::GraphEdit::EditMedia {
                    node,
                    edit: crate::service::MediaEdit::AddPlaylist {
                        name: "Second".into(),
                    },
                },
            ));
            state.dispatch(AppRequest::EditGraph(
                crate::service::GraphEdit::EditMedia {
                    node,
                    edit: crate::service::MediaEdit::AddTracks {
                        playlist: 1,
                        tracks: vec![track("gamma")],
                        at: None,
                    },
                },
            ));
            state.dispatch(AppRequest::EditGraph(
                crate::service::GraphEdit::EditMedia {
                    node,
                    edit: crate::service::MediaEdit::SetActivePlaylist { playlist: 1 },
                },
            ));
        });
    });
    wait_until(Duration::from_secs(3), || {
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
                .map(|list| list.id)
                == Some(1)
        })
    });
    view.read_with(cx, |shell, _| {
        assert!(
            shell.graph_view.media_clear_confirm.is_some(),
            "the switch alone does not retire the arming: only a render does"
        );
    });
    render(cx);
    view.read_with(cx, |shell, _| {
        assert!(
            shell.graph_view.media_clear_confirm.is_none(),
            "the next render drops the stale arming"
        );
    });
    finish_service(runtime);
}

/// The armed face renders frame after frame — plain, then with the clear
/// slot hovered (whose dress the arming suppresses), then back to rest —
/// without panicking.
#[gpui_kit::test]
fn the_armed_confirm_face_renders_without_panicking(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, node) = media_card(cx);
    let center = clear_at(&view, cx, node);
    click(cx, center);
    render(cx);
    render(cx);
    view.update(cx, |shell, cx| {
        shell.graph_view.hovered_media = Some((node, MediaControl::Clear));
        cx.notify();
    });
    render(cx);
    view.update(cx, |shell, cx| {
        shell.graph_view.hovered_media = None;
        cx.notify();
    });
    render(cx);
    view.read_with(cx, |shell, _| {
        assert!(
            shell.graph_view.media_clear_confirm.is_some(),
            "rendering never touches the arming itself"
        );
    });
    finish_service(runtime);
}

/// The armed face asks its question whole. The clear slot is only as wide
/// as the resting button and the face's line is fitted to it: a label that
/// outgrows it comes back cut to an ellipsis, which asks nothing.
///
/// The test text system paces every character at an `m`'s width — far
/// wider than this label's real glyphs — so a line that fits here has a
/// wide margin in a real window (`card-confirm.png` records that one).
/// Measured on the painter's own line at 100% and at both ends of the zoom
/// range, where the line and its room scale together.
#[gpui_kit::test]
fn the_confirm_face_shows_its_question_whole(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, node) = media_card(cx);
    for zoom in [0.25, 1., 2.] {
        view.update(cx, |shell, cx| {
            shell.graph_view.camera = Camera {
                pan_x: 100.,
                pan_y: 80.,
                zoom,
                adjusted: true,
            };
            cx.notify();
        });
        settle_panels(cx);
        let frame = canvas_frame(&view, cx);
        let media = media_of(&frame, node);
        let (text, width, room) = cx.update(|window, _| {
            let line = crate::ui::pages::graph::media::live::confirm_label_line(
                media.clear.size.width,
                media.scale,
                window,
            );
            let width = f32::from(line.width());
            let room = media.clear.size.width - 2. * crate::ui::theme::SPACE_1 * media.scale;
            (line.text.to_string(), width, room)
        });
        assert!(
            !text.ends_with('…'),
            "zoom {zoom}: the question is cut to {text:?} ({width} px in {room} px)"
        );
    }
    finish_service(runtime);
}
