//! The media card's managed tooltips: the pointer-driven `media_tooltip`
//! record against a real window's canvas, the shared show delay, and the
//! press/wheel paths that retract it.

use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;

use super::*;

use crate::service::{PlayMode, ServiceRuntime, Track};
use crate::ui::pages::graph::graph_canvas::{MediaControl, MediaLayout};
use crate::ui::pages::graph::media::hover::{HANDLE_FADE, HandleSlot, handle_mix};
use crate::ui::presentation::media_mode_label;
use moiren_core::graph::NodeKind;

/// Long titles: wide enough that the title column cannot spell them at any
/// zoom the fit camera picks, so their rows record a full-title tooltip.
const LONG_TITLE: &str = "Track with a fairly long name that surely cannot fit the column";

/// A media card alone on a clear canvas, its service stopped: nothing
/// later overwrites the crafted state.
fn media_card<'a>(
    cx: &'a mut gpui_kit::TestAppContext,
    titles: Option<&[&str]>,
) -> (
    Entity<StudioShell>,
    &'a mut gpui_kit::VisualTestContext,
    moiren_core::graph::NodeId,
) {
    let (view, cx, runtime, node) = running_media_card(cx, titles);
    finish_service(runtime);
    (view, cx, node)
}

/// [`media_card`] with its service still running, for a test that still
/// has a request to send first. `titles` spells the track list (seven long
/// titles, except where a test says otherwise); with `None` the list stays
/// empty, so the list window is all blank rest.
fn running_media_card<'a>(
    cx: &'a mut gpui_kit::TestAppContext,
    titles: Option<&[&str]>,
) -> (
    Entity<StudioShell>,
    &'a mut gpui_kit::VisualTestContext,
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
    if let Some(titles) = titles {
        let count = titles.len();
        let tracks: Vec<Track> = titles
            .iter()
            .enumerate()
            .map(|(index, title)| Track {
                path: Path::new("C:/media").join(format!("t{index}.wav")),
                title: (*title).to_owned(),
                duration_secs: Some(180),
            })
            .collect();
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| {
                state.dispatch(crate::service::AppRequest::EditGraph(
                    crate::service::GraphEdit::EditMedia {
                        node,
                        edit: crate::service::MediaEdit::AddTracks {
                            playlist: 0,
                            tracks,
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
                .is_some_and(|list| list.tracks.len() == count)
        });
    }
    (view, cx, runtime, node)
}

/// [`media_card`] with track `selected` highlighted: the console then names
/// it.
fn selected_media_card<'a>(
    cx: &'a mut gpui_kit::TestAppContext,
    titles: &[&str],
    selected: usize,
) -> (
    Entity<StudioShell>,
    &'a mut gpui_kit::VisualTestContext,
    moiren_core::graph::NodeId,
) {
    let (view, cx, runtime, node) = running_media_card(cx, Some(titles));
    let on_row = title_position(&view, cx, node, selected);
    cx.simulate_click(on_row, Modifiers::default());
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(node)
            .and_then(|entry| entry.media.as_ref())
            .is_some_and(|media| media.current == Some(selected))
    });
    finish_service(runtime);
    (view, cx, node)
}

/// The card's index in a fresh canvas frame, so the helpers below can read
/// its geometry.
fn media_index(frame: &CanvasFrame, node: moiren_core::graph::NodeId) -> usize {
    frame
        .world
        .nodes
        .iter()
        .position(|probe| probe.node_id == Some(node))
        .expect("the media card is projected")
}

/// The window position of one media slot's center (a transport button, the
/// chip, a footer action), read off a fresh canvas frame so a simulated
/// pointer lands exactly where the hit test looks.
fn slot_position(
    view: &Entity<StudioShell>,
    cx: &mut gpui_kit::VisualTestContext,
    node: moiren_core::graph::NodeId,
    pick: impl Fn(&MediaLayout) -> &Bounds<f32>,
) -> Point<Pixels> {
    let frame = canvas_frame(view, cx);
    let layout = frame.nodes[media_index(&frame, node)]
        .media
        .as_ref()
        .expect("the media card has a media layout");
    let slot = pick(layout);
    frame.bounds.origin + point(px(slot.center().x), px(slot.center().y))
}

/// The window position of a list row's title column center.
fn title_position(
    view: &Entity<StudioShell>,
    cx: &mut gpui_kit::VisualTestContext,
    node: moiren_core::graph::NodeId,
    row: usize,
) -> Point<Pixels> {
    let frame = canvas_frame(view, cx);
    let index = media_index(&frame, node);
    let card = &frame.world.nodes[index];
    let layout = frame.nodes[index]
        .media
        .as_ref()
        .expect("the media card has a media layout");
    let row = layout.row(
        card.media
            .as_ref()
            .expect("the playlist projects")
            .tracks
            .len(),
        row,
        frame.media_scroll(node),
    );
    frame.bounds.origin
        + point(
            px(row.title.bounds.center().x),
            px(row.title.bounds.center().y),
        )
}

/// The published canvas frame — the very geometry the sync read its hit
/// and anchors against.
fn published_layout(
    view: &Entity<StudioShell>,
    cx: &mut gpui_kit::VisualTestContext,
) -> Rc<CanvasFrame> {
    view.read_with(cx, |shell, _| {
        shell
            .graph_view
            .canvas_frame
            .read()
            .expect("the canvas frame is published")
    })
}

#[gpui_kit::test]
fn a_hover_on_the_mode_button_records_the_mode_label(cx: &mut gpui_kit::TestAppContext) {
    let titles = [LONG_TITLE; 7];
    let (view, cx, node) = media_card(cx, Some(&titles));
    let on_mode = slot_position(&view, cx, node, |layout| &layout.mode);
    cx.simulate_mouse_move(on_mode, None, Modifiers::default());
    let frame = published_layout(&view, cx);
    let layout = frame.nodes[media_index(&frame, node)]
        .media
        .as_ref()
        .expect("the media card has a media layout")
        .clone();
    view.read_with(cx, |shell, _| {
        assert_eq!(
            shell.graph_view.hovered_media,
            Some((node, MediaControl::Mode)),
            "the move tracks the mode button"
        );
        let tooltip = shell
            .graph_view
            .media_tooltip
            .as_ref()
            .expect("the mode button records its tooltip");
        assert_eq!(tooltip.text, media_mode_label(PlayMode::Sequential));
        assert_eq!(tooltip.anchor, frame.window_rect(layout.mode));
    });
    render(cx);
}

/// The blank rest of the list window is the wheel target, not a control:
/// the hover still tracks it, but it says nothing.
#[gpui_kit::test]
fn a_hover_on_the_blank_list_window_records_nothing(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, node) = media_card(cx, None);
    let frame = canvas_frame(&view, cx);
    let list = frame.nodes[media_index(&frame, node)]
        .media
        .as_ref()
        .expect("the media card has a media layout")
        .list;
    let center = frame.bounds.origin + point(px(list.center().x), px(list.center().y));
    cx.simulate_mouse_move(center, None, Modifiers::default());
    view.read_with(cx, |shell, _| {
        assert_eq!(
            shell.graph_view.hovered_media,
            Some((node, MediaControl::List)),
            "the hit test still names the blank rest"
        );
        assert_eq!(
            shell.graph_view.media_tooltip, None,
            "the blank rest says nothing"
        );
    });
    render(cx);
}

/// A truncated row records the row's full title, anchored at the title
/// column the pointer rests on.
#[gpui_kit::test]
fn a_hover_on_a_truncated_row_title_records_the_full_title(cx: &mut gpui_kit::TestAppContext) {
    let titles = [LONG_TITLE; 7];
    let (view, cx, node) = media_card(cx, Some(&titles));
    let on_title = title_position(&view, cx, node, 0);
    cx.simulate_mouse_move(on_title, None, Modifiers::default());
    let frame = published_layout(&view, cx);
    let index = media_index(&frame, node);
    let tracks = frame.world.nodes[index]
        .media
        .as_ref()
        .expect("the playlist projects")
        .tracks
        .len();
    let title_rect = frame.nodes[index]
        .media
        .as_ref()
        .expect("the media card has a media layout")
        .row(tracks, 0, frame.media_scroll(node))
        .title
        .bounds;
    view.read_with(cx, |shell, _| {
        assert_eq!(
            shell.graph_view.hovered_media,
            Some((node, MediaControl::Row { index: 0 })),
            "the move tracks the row body"
        );
        let tooltip = shell
            .graph_view
            .media_tooltip
            .as_ref()
            .expect("the truncated title records its tooltip");
        assert_eq!(tooltip.text, titles[0], "the full title, not a clipped one");
        assert_eq!(tooltip.anchor, frame.window_rect(title_rect));
    });
    render(cx);
}

/// The recorded request is immediate, but the bubble waits out the shared
/// 500 ms show delay: the overlay stays silent until the delay is out, and
/// the delayed show then reaches it.
#[gpui_kit::test]
fn a_hover_waits_out_the_shared_show_delay(cx: &mut gpui_kit::TestAppContext) {
    let titles = [LONG_TITLE; 7];
    let (view, cx, node) = media_card(cx, Some(&titles));
    // Count the overlay's own notifications: nothing else in this test
    // touches it, so the delayed show is the only counted event.
    let notifications = Rc::new(Cell::new(0usize));
    view.update(cx, |shell, cx| {
        let cell = Rc::clone(&notifications);
        let subscription = cx.observe(&shell.graph_view.media_tooltip_overlay, move |_, _, _| {
            cell.set(cell.get() + 1);
        });
        subscription.detach();
    });
    let on_mode = slot_position(&view, cx, node, |layout| &layout.mode);
    cx.simulate_mouse_move(on_mode, None, Modifiers::default());
    view.read_with(cx, |shell, _| {
        assert!(
            shell.graph_view.media_tooltip.is_some(),
            "the request is recorded at once"
        );
    });
    let before = notifications.get();
    render(cx);
    cx.executor().advance_clock(Duration::from_millis(499));
    cx.run_until_parked();
    assert_eq!(
        notifications.get(),
        before,
        "the bubble waits out the shared show delay"
    );
    cx.executor().advance_clock(Duration::from_millis(1));
    cx.run_until_parked();
    assert!(
        notifications.get() > before,
        "the delayed show reaches the overlay when the delay is out"
    );
    render(cx);
}

/// A press on the canvas dismisses the pending tooltip at once, the way the
/// element-side triggers do.
#[gpui_kit::test]
fn a_press_on_the_canvas_dismisses_the_tooltip_at_once(cx: &mut gpui_kit::TestAppContext) {
    let titles = [LONG_TITLE; 7];
    let (view, cx, node) = media_card(cx, Some(&titles));
    let on_mode = slot_position(&view, cx, node, |layout| &layout.mode);
    cx.simulate_mouse_move(on_mode, None, Modifiers::default());
    view.read_with(cx, |shell, _| {
        assert!(shell.graph_view.media_tooltip.is_some());
    });
    // The canvas's blank corner, past every card.
    let frame = canvas_frame(&view, cx);
    let void = frame.bounds.origin + point(px(6.), frame.bounds.size.height - px(6.));
    cx.simulate_mouse_down(void, MouseButton::Left, Modifiers::default());
    view.read_with(cx, |shell, _| {
        assert_eq!(
            shell.graph_view.media_tooltip, None,
            "the press dismisses the pending tooltip"
        );
    });
    render(cx);
}

/// Wheeling the list retracts the stale tooltip: the rows move under a
/// stationary cursor, and the re-derived hit — here row 2's short title —
/// says nothing, so the record clears.
#[gpui_kit::test]
fn wheeling_the_list_retracts_the_stale_tooltip(cx: &mut gpui_kit::TestAppContext) {
    let mut titles = [LONG_TITLE; 7];
    titles[2] = "Ok";
    let (view, cx, node) = media_card(cx, Some(&titles));
    let on_title = title_position(&view, cx, node, 0);
    cx.simulate_mouse_move(on_title, None, Modifiers::default());
    view.read_with(cx, |shell, _| {
        let tooltip = shell
            .graph_view
            .media_tooltip
            .as_ref()
            .expect("the truncated title records its tooltip");
        assert_eq!(
            tooltip.text, titles[0],
            "row 0's full title is up before the wheel"
        );
    });
    // One notch, scaled to overshoot the remaining range: the offset rides
    // to its limit (two rows), and the pointer's spot then holds row 2.
    let (_, limit, scale) = canvas_frame(&view, cx)
        .scrollable_media_list(on_title)
        .expect("the title sits in a scrollable list window");
    let notch = -(limit + crate::ui::theme::card::MEDIA_ROW_H) * scale / 60.;
    cx.simulate_event(ScrollWheelEvent {
        position: on_title,
        delta: ScrollDelta::Lines(point(0., notch)),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
    });
    view.read_with(cx, |shell, _| {
        assert_eq!(
            shell.graph_view.hovered_media, None,
            "the scroll clears the stale hover"
        );
        assert_eq!(
            shell.graph_view.media_tooltip, None,
            "the re-derived hit — row 2's short title — says nothing"
        );
    });
    render(cx);
}

/// The pointer leaving the canvas altogether — here for the tab strip at
/// the window's corner — must not strand the bubble or the control's
/// hover: the canvas hears no pointer report out there, so its hover-out
/// settles both.
#[gpui_kit::test]
fn leaving_the_canvas_retracts_the_tooltip_and_the_hover(cx: &mut gpui_kit::TestAppContext) {
    let titles = [LONG_TITLE; 7];
    let (view, cx, node) = media_card(cx, Some(&titles));
    let on_mode = slot_position(&view, cx, node, |layout| &layout.mode);
    cx.simulate_mouse_move(on_mode, None, Modifiers::default());
    view.read_with(cx, |shell, _| {
        assert!(
            shell.graph_view.media_tooltip.is_some(),
            "the hover on the mode button records its tooltip"
        );
    });
    // The window's corner: the chrome, well past the canvas's top-left.
    cx.simulate_mouse_move(point(px(2.), px(2.)), None, Modifiers::default());
    render(cx);
    view.read_with(cx, |shell, _| {
        assert_eq!(
            shell.graph_view.media_tooltip, None,
            "the hover-out retracts the tooltip the pointer left behind"
        );
        assert_eq!(
            shell.graph_view.hovered_media, None,
            "the hover-out settles the control's hover dress too"
        );
    });
}

/// A row the pointer was on when it left the canvas takes the same exit as
/// a pointer that merely moved to another control: the handle slot's
/// fade-out is recorded for that row, so its grip fades instead of
/// staying painted until the pointer returns.
#[gpui_kit::test]
fn leaving_the_canvas_fades_the_hovered_row_grip_out(cx: &mut gpui_kit::TestAppContext) {
    let titles = [LONG_TITLE; 7];
    let (view, cx, node) = media_card(cx, Some(&titles));
    // Row 2's body, between the handle column and the remove column.
    let frame = canvas_frame(&view, cx);
    let layout = frame.nodes[media_index(&frame, node)]
        .media
        .as_ref()
        .expect("the media card has a media layout");
    let row = layout.row(titles.len(), 2, 0.);
    let on_row = frame.bounds.origin + point(px(row.bounds.center().x), px(row.bounds.center().y));
    cx.simulate_mouse_move(on_row, None, Modifiers::default());
    view.read_with(cx, |shell, _| {
        assert_eq!(
            shell.graph_view.hovered_media,
            Some((node, MediaControl::Row { index: 2 })),
            "the move tracks row 2"
        );
    });
    cx.simulate_mouse_move(point(px(2.), px(2.)), None, Modifiers::default());
    view.read_with(cx, |shell, _| {
        assert_eq!(shell.graph_view.hovered_media, None, "the hover left");
        let fade = shell
            .graph_view
            .media_handle_fade
            .expect("leaving the canvas records the row's fade-out");
        assert_eq!(fade.slot(), HandleSlot { node, row: 2 });
    });
    render(cx);
}

/// A second pointer report over the same control re-derives the same text
/// at the same anchor and must not re-request it: the overlay stays
/// silent, so the enter animation never replays under a resting pointer.
#[gpui_kit::test]
fn the_same_hover_reports_nothing_new_to_the_overlay(cx: &mut gpui_kit::TestAppContext) {
    let titles = [LONG_TITLE; 7];
    let (view, cx, node) = media_card(cx, Some(&titles));
    let notifications = Rc::new(Cell::new(0usize));
    view.update(cx, |shell, cx| {
        let cell = Rc::clone(&notifications);
        let subscription = cx.observe(&shell.graph_view.media_tooltip_overlay, move |_, _, _| {
            cell.set(cell.get() + 1);
        });
        subscription.detach();
    });
    let on_mode = slot_position(&view, cx, node, |layout| &layout.mode);
    cx.simulate_mouse_move(on_mode, None, Modifiers::default());
    let after_first = notifications.get();
    // A jitter within the same slot: same hit, same text, same anchor.
    let jittered = on_mode + point(px(2.), px(2.));
    cx.simulate_mouse_move(jittered, None, Modifiers::default());
    view.read_with(cx, |shell, _| {
        assert!(
            shell.graph_view.media_tooltip.is_some(),
            "the hover holds across the jitter"
        );
    });
    assert_eq!(
        notifications.get(),
        after_first,
        "the same tooltip is not re-requested"
    );
}

/// The console's identity block follows the row rule: a title the card cut
/// short bubbles in full, anchored at the whole block.
#[gpui_kit::test]
fn a_cut_console_title_bubbles_in_full(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, node) = selected_media_card(cx, &[LONG_TITLE; 3], 0);
    let on_title = slot_position(&view, cx, node, |layout| &layout.title.bounds);
    cx.simulate_mouse_move(on_title, None, Modifiers::default());
    view.read_with(cx, |shell, _| {
        let tooltip = shell
            .graph_view
            .media_tooltip
            .as_ref()
            .expect("the cut console title records its tooltip");
        assert_eq!(
            tooltip.text, LONG_TITLE,
            "the full title, not a clipped one"
        );
    });
    let frame = published_layout(&view, cx);
    let block = frame.nodes[media_index(&frame, node)]
        .media
        .as_ref()
        .expect("the media card has a media layout")
        .now_playing;
    assert_eq!(
        view.read_with(cx, |shell, _| shell
            .graph_view
            .media_tooltip
            .as_ref()
            .map(|tip| tip.anchor)),
        Some(frame.window_rect(block)),
        "the bubble hangs off the whole identity block"
    );
    render(cx);
}

/// A console title the card spells out in full needs no bubble: hovering
/// the identity block records the hover and says nothing.
#[gpui_kit::test]
fn a_console_title_spelled_out_says_nothing(cx: &mut gpui_kit::TestAppContext) {
    let titles = ["Ok"; 3];
    let (view, cx, node) = selected_media_card(cx, &titles, 0);
    let on_title = slot_position(&view, cx, node, |layout| &layout.title.bounds);
    cx.simulate_mouse_move(on_title, None, Modifiers::default());
    view.read_with(cx, |shell, _| {
        assert_eq!(
            shell.graph_view.hovered_media,
            Some((node, MediaControl::NowPlaying)),
            "the pointer rests on the identity block"
        );
        assert_eq!(
            shell.graph_view.media_tooltip, None,
            "a whole title on the card needs no bubble"
        );
    });
    render(cx);
}

/// A grip the wheel catches mid fade-in reverses instead of finishing its
/// entrance on a row nobody hovers: scrolling off a hovered row records
/// that row's fade-out, the same as a pointer moving off it.
#[gpui_kit::test]
fn wheeling_the_list_reverses_the_grip_still_fading_in(cx: &mut gpui_kit::TestAppContext) {
    let titles = [LONG_TITLE; 7];
    let (view, cx, node) = media_card(cx, Some(&titles));
    let on_row = title_position(&view, cx, node, 0);
    cx.simulate_mouse_move(on_row, None, Modifiers::default());
    view.read_with(cx, |shell, _| {
        assert_eq!(
            shell.graph_view.hovered_media,
            Some((node, MediaControl::Row { index: 0 })),
            "the move tracks row 0"
        );
    });
    // One notch, scaled to overshoot the remaining range.
    let (_, limit, scale) = canvas_frame(&view, cx)
        .scrollable_media_list(on_row)
        .expect("the row sits in a scrollable list window");
    let notch = -(limit + crate::ui::theme::card::MEDIA_ROW_H) * scale / 60.;
    cx.simulate_event(ScrollWheelEvent {
        position: on_row,
        delta: ScrollDelta::Lines(point(0., notch)),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
    });
    let slot = HandleSlot { node, row: 0 };
    view.read_with(cx, |shell, _| {
        assert_eq!(
            shell.graph_view.hovered_media, None,
            "the scroll clears the hover"
        );
        let fade = shell
            .graph_view
            .media_handle_fade
            .expect("the wheel records the row it un-hovers");
        assert_eq!(fade.slot(), slot);
        let settled = Instant::now() + 2 * HANDLE_FADE;
        assert_eq!(
            handle_mix(Some(fade), Some(slot), settled),
            0.,
            "the grip ends hidden, not fully shown on an un-hovered row"
        );
    });
    render(cx);
}
