use super::*;

use super::media_harness::{drag_to, media_card, media_layout, press, up};

/// The scrollbar element id for `node`'s media list (the canvas id, not the
/// `NodeId` — the same convention as the application rows' bar).
fn bar_id(frame: &CanvasFrame, node: moiren_core::graph::NodeId) -> gpui_kit::SharedString {
    let canvas_id = frame
        .world
        .nodes
        .iter()
        .find(|card| card.node_id == Some(node))
        .expect("media card in the frame")
        .id
        .clone();
    gpui_kit::SharedString::from(format!("scrollbar-media-list-{}", canvas_id))
}

/// Eight tracks overflow the five-row window, so the bar mounts. A wheel
/// over the list scrolls and reveals the bar (the Scrolling-mode bar only
/// mounts its mouse listeners while visible, and hover alone cannot reveal
/// it); grabbing the thumb and moving it through half of its travel then
/// scrolls the list without touching the camera. The release point is half
/// of the thumb's travel — not the track's own middle, which the
/// proportional thumb mapping saturates past (the offset would clamp to
/// the far end instead of landing strictly inside the range).
#[gpui_kit::test]
fn dragging_the_media_thumb_scrolls_the_list_and_leaves_the_camera_alone(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime, node) = media_card(cx, 8);
    let frame = canvas_frame(&view, cx);
    let (media, tracks) = media_layout(&frame, node);
    let limit = crate::ui::pages::graph::graph_canvas::MediaLayout::scroll_limit(tracks);
    assert!(limit > 0., "eight tracks must overflow the row window");
    let bar = bar_id(&frame, node);
    let track = cx.update(|window, _| {
        assert!(
            window.try_find(bar.clone()).is_some(),
            "an overflowing list mounts its bar"
        );
        window.find(bar).bounds()
    });
    let before_camera = frame.camera;
    // One wheel over the list primes the bar: it scrolls and puts the bar
    // into its post-scroll visibility window.
    let list = frame.window_rect(media.list);
    cx.simulate_event(ScrollWheelEvent {
        position: list.center(),
        delta: ScrollDelta::Lines(point(0., -1.)),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
    });
    render(cx);
    let scrolled = view.update(cx, |shell, _| {
        shell
            .graph_view
            .media_scroll
            .snapshot()
            .get(&node)
            .copied()
            .unwrap_or(0.)
    });
    assert!(
        scrolled > 0. && scrolled < limit,
        "the wheel primed the thumb away from both ends"
    );
    // Mirror the kit's thumb geometry (2px inset, 32px minimum length, both
    // scaled) to find the grab point inside the thumb at its current spot
    // and the release point at half of its travel.
    let s = media.scale;
    let container = f32::from(track.size.height);
    let content = container + limit * s;
    let logical_length = (container / content * container)
        .max(32. * s)
        .min(container);
    let inset = 2. * s;
    let length = logical_length - inset * 2.;
    let travel = container - logical_length;
    let progress = (scrolled / limit).clamp(0., 1.);
    let grab = point(
        track.center().x,
        track.top() + px(inset + progress * travel + length / 2.),
    );
    let release = point(grab.x, track.top() + px(inset + length / 2. + travel / 2.));
    press(cx, grab);
    drag_to(cx, release);
    up(cx, release);
    let (offset, after_camera) = view.update(cx, |shell, _| {
        (
            shell.graph_view.media_scroll.snapshot().get(&node).copied(),
            shell.graph_view.camera,
        )
    });
    let offset = offset.expect("the thumb drag left an offset behind");
    assert!(offset > 0., "the thumb drag kept the list scrolled");
    assert!(offset < limit, "the mid-travel drag must not clamp");
    // Half of the thumb's travel maps to half of the scroll range.
    assert!(
        (offset - limit / 2.).abs() <= 1.,
        "the thumb maps proportionally, got {offset} of {limit}"
    );
    assert_eq!(after_camera, before_camera, "the camera never moves");
    finish_service(runtime);
}

/// Two tracks fit the fixed window: no scroll range, no bar.
#[gpui_kit::test]
fn a_media_list_that_fits_mounts_no_scrollbar(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, node) = media_card(cx, 2);
    let frame = canvas_frame(&view, cx);
    let bar = bar_id(&frame, node);
    render(cx);
    cx.update(|window, _| {
        assert!(window.try_find(bar).is_none());
    });
    finish_service(runtime);
}

/// A node drag under way hides the bar: the layer must neither show nor
/// take presses while any graph gesture owns the pointer.
#[gpui_kit::test]
fn the_media_scrollbar_hides_while_a_node_drag_is_under_way(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, node) = media_card(cx, 8);
    let frame = canvas_frame(&view, cx);
    let bar = bar_id(&frame, node);
    render(cx);
    cx.update(|window, _| {
        assert!(window.try_find(bar.clone()).is_some());
    });
    view.update(cx, |shell, _| {
        shell.graph_gestures.node_drag = Some((node, 0., 0.));
    });
    render(cx);
    cx.update(|window, _| {
        assert!(
            window.try_find(bar.clone()).is_none(),
            "the bar hides while a node drag is under way"
        );
    });
    view.update(cx, |shell, _| {
        shell.graph_gestures.node_drag = None;
    });
    render(cx);
    cx.update(|window, _| {
        assert!(
            window.try_find(bar).is_some(),
            "the bar returns after the drag"
        );
    });
    finish_service(runtime);
}
