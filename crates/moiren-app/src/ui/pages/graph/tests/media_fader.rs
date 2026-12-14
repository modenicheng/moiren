//! The media card's right-strip fader: the same `VirtualInputGain` knob the
//! virtual input cards carry, dragging, wheeling and double-click resetting
//! the node's strip gain — without ever dragging the card or panning the
//! canvas.

use super::*;
use crate::service::{AppRequest, GraphEdit};
use crate::ui::pages::graph::graph_canvas::KnobControl;
use moiren_core::graph::NodeKind;

/// `add_node` resolves the first node of a kind, so a media card added to a
/// rig that may already hold one needs its own wait: dispatch an AddNode and
/// return the id that is new.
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

/// A media card parked at an explicit spot stays clear of every other card,
/// so the pointer work below can never land on a covering card.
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

/// A media card alone on a clear canvas, its service state settled; returns
/// the fader dial in window space plus the layout scale.
fn media_fader_rig(
    cx: &mut gpui_kit::TestAppContext,
) -> (
    Entity<StudioShell>,
    &mut VisualTestContext,
    crate::service::ServiceRuntime,
    moiren_core::graph::NodeId,
    Bounds<Pixels>,
    f32,
) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    settle_panels(cx);
    let node = add_media_node(&view, cx);
    place_at(&view, cx, node, 700., 400.);
    let frame = canvas_frame(&view, cx);
    let (card, layout) = frame
        .world
        .nodes
        .iter()
        .zip(&frame.nodes)
        .find(|(card, _)| card.node_id == Some(node))
        .expect("media card in the frame");
    let knob = layout
        .knobs
        .first()
        .expect("the media card carries the strip knob");
    assert_eq!(card.knobs.len(), 1, "the media card projects one knob");
    assert_eq!(card.knobs[0].control, KnobControl::VirtualInputGain);
    assert!(layout.output_fader && !layout.virtual_fader);
    let dial = frame.window_rect(knob.dial);
    (view, cx, runtime, node, dial, layout.scale)
}

fn strip_gain(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    node: moiren_core::graph::NodeId,
) -> f64 {
    view.update(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .node(node)
            .map(|entry| entry.mixer.gain)
            .unwrap_or(f64::NAN)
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

/// Grabbing the track below the cap and dragging it to the top sweeps the
/// strip gain up past unity — and the gesture stays a control drag: no card
/// drag, no pan, the camera and the card's position untouched.
#[gpui_kit::test]
fn dragging_the_media_fader_raises_the_strip_gain_without_moving_the_card_or_camera(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime, node, dial, scale) = media_fader_rig(cx);
    let before_camera = canvas_frame(&view, cx).camera;
    let before_gain = strip_gain(&view, cx, node);
    let grab = point(dial.center().x, dial.center().y + px(8. * scale));
    let top = point(dial.center().x, dial.top() + px(2.));
    press(cx, grab);
    drag_to(cx, top);
    view.read_with(cx, |shell, _| {
        assert!(shell.graph_gestures.node_drag.is_none());
        assert!(shell.graph_gestures.pan_grab.is_none());
    });
    up(cx, top);
    wait_for_graph(&view, cx, |graph| {
        graph.node(node).is_some_and(|entry| entry.mixer.gain > 1.)
    });
    assert!(
        strip_gain(&view, cx, node) > before_gain,
        "the drag raised the gain above unity"
    );
    let after = canvas_frame(&view, cx);
    assert_close(after.camera.zoom, before_camera.zoom);
    assert_close(after.camera.pan_x, before_camera.pan_x);
    assert_close(after.camera.pan_y, before_camera.pan_y);
    let moved = view.update(cx, |shell, _| {
        shell.graph_view.node_positions.get(&node).copied()
    });
    assert_eq!(moved, Some((700., 400.)), "the card never moved");
    finish_service(runtime);
}

/// Two presses on the track in quick succession reset to the default gain,
/// exactly like the virtual input's and the inspector's faders.
#[gpui_kit::test]
fn double_clicking_the_media_fader_resets_to_unity(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, node, dial, scale) = media_fader_rig(cx);
    // Raise the gain first: one track press below the cap jumps the value.
    let below_cap = point(dial.center().x, dial.center().y + px(8. * scale));
    cx.simulate_click(below_cap, Modifiers::default());
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(node)
            .is_some_and(|entry| (entry.mixer.gain - 1.).abs() > 1e-6)
    });
    // Arm the double-click detector with an unrelated element, so the next
    // two presses on the track count as one double click.
    view.update(cx, |shell, _| {
        shell.element_double_clicked(StudioShell::element_key("test", "unrelated press"));
    });
    let center = dial.center();
    cx.simulate_mouse_down(center, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(center, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_down(center, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(center, MouseButton::Left, Modifiers::default());
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(node)
            .is_some_and(|entry| (entry.mixer.gain - 1.).abs() < 1e-6)
    });
    finish_service(runtime);
}

/// One wheel notch over the track steps the gain up and never reaches the
/// canvas's own zoom policy.
#[gpui_kit::test]
fn wheeling_over_the_media_fader_steps_the_gain_up(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, node, dial, _) = media_fader_rig(cx);
    let before_camera = canvas_frame(&view, cx).camera;
    let before_gain = strip_gain(&view, cx, node);
    let center = dial.center();
    cx.simulate_mouse_move(center, None, Modifiers::default());
    cx.simulate_event(ScrollWheelEvent {
        position: center,
        delta: ScrollDelta::Lines(point(0., 3.)),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
    });
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(node)
            .is_some_and(|entry| entry.mixer.gain > before_gain)
    });
    assert_close((20. * strip_gain(&view, cx, node).log10()) as f32, 1.);
    let after = canvas_frame(&view, cx);
    assert_close(after.camera.zoom, before_camera.zoom);
    assert_close(after.camera.pan_x, before_camera.pan_x);
    assert_close(after.camera.pan_y, before_camera.pan_y);
    finish_service(runtime);
}

fn touchpad(
    cx: &mut VisualTestContext,
    position: Point<Pixels>,
    phase: TouchPhase,
    dx: f32,
    dy: f32,
) {
    cx.simulate_event(ScrollWheelEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(dx), px(dy))),
        modifiers: Modifiers::default(),
        touch_phase: phase,
    });
}

#[gpui_kit::test]
fn a_canvas_pan_stays_a_pan_when_the_media_fader_passes_under_the_pointer(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime, node, dial, _) = media_fader_rig(cx);
    let before = canvas_frame(&view, cx).camera;
    let pointer = dial.center() + point(px(48.), px(0.));
    cx.simulate_mouse_move(pointer, None, Modifiers::default());
    touchpad(cx, pointer, TouchPhase::Started, 48., 0.);
    let panned = canvas_frame(&view, cx);
    assert_close(panned.camera.pan_x, before.pan_x + 48.);
    let sent = view.read_with(cx, |shell, cx| shell.state.read(cx).dispatched.len());
    // The first small turn must move the canvas immediately, even over the
    // fader. Turning back must not require a second Started event either.
    touchpad(cx, pointer, TouchPhase::Moved, 0., -0.25);
    let corner = canvas_frame(&view, cx).camera;
    assert_close(corner.pan_y, before.pan_y - 0.25);
    touchpad(cx, pointer, TouchPhase::Moved, 0., -23.75);
    touchpad(cx, pointer, TouchPhase::Moved, 0.5, 0.);
    view.read_with(cx, |shell, cx| {
        assert_eq!(shell.state.read(cx).dispatched.len(), sent)
    });
    let after = canvas_frame(&view, cx);
    assert_close(after.camera.pan_x, before.pan_x + 48.5);
    assert_close(after.camera.pan_y, before.pan_y - 24.);
    assert_close(after.camera.zoom, before.zoom);
    assert_eq!(strip_gain(&view, cx, node), 1.);
    finish_service(runtime);
}

#[gpui_kit::test]
fn the_media_fader_tracks_vertical_touchpad_travel_like_a_strip(cx: &mut gpui_kit::TestAppContext) {
    use crate::ui::widgets::fader::FaderScale;
    let (view, cx, runtime, node, dial, scale) = media_fader_rig(cx);
    let pointer = dial.center();
    cx.simulate_mouse_move(pointer, None, Modifiers::default());
    // No service poll between samples: the second delta builds on the first.
    // The cap's extra grab area overhangs both ends of the actual rail.
    let rail =
        f32::from(dial.size.height) - crate::ui::theme::card::VIRTUAL_INPUT_FADER_GRAB * scale;
    let travel = rail * 0.05;
    touchpad(cx, pointer, TouchPhase::Started, 0., -travel);
    touchpad(cx, pointer, TouchPhase::Moved, 0., -travel);
    touchpad(cx, pointer, TouchPhase::Ended, 0., 0.);
    wait_until(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            !shell.state.read(cx).pending_request
        })
    });
    let actual = FaderScale::position(strip_gain(&view, cx, node));
    assert_close(actual, FaderScale::position(1.) - 0.1);
    finish_service(runtime);
}

#[gpui_kit::test]
fn horizontal_start_on_a_fader_pans_until_a_new_vertical_gesture(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime, node, dial, _) = media_fader_rig(cx);
    let before = canvas_frame(&view, cx).camera;
    let pointer = dial.center();
    cx.simulate_mouse_move(pointer, None, Modifiers::default());
    touchpad(cx, pointer, TouchPhase::Started, 3., 1.);
    touchpad(cx, pointer, TouchPhase::Moved, 0., -8.);
    touchpad(cx, pointer, TouchPhase::Ended, 0., 0.);
    let after = canvas_frame(&view, cx).camera;
    assert_close(after.pan_x, before.pan_x + 3.);
    assert_close(after.pan_y, before.pan_y - 7.);
    view.read_with(cx, |shell, cx| {
        assert!(!shell.state.read(cx).pending_request)
    });
    touchpad(cx, pointer, TouchPhase::Started, 0., -8.);
    touchpad(cx, pointer, TouchPhase::Cancelled, 0., 0.);
    wait_for_graph(&view, cx, |graph| graph.node(node).unwrap().mixer.gain > 1.);
    assert_eq!(canvas_frame(&view, cx).camera, after);
    touchpad(cx, pointer, TouchPhase::Moved, 0., -8.);
    assert_close(canvas_frame(&view, cx).camera.pan_y, after.pan_y - 8.);
    finish_service(runtime);
}

#[cfg(windows)]
#[gpui_kit::test]
fn virtual_input_scroll_stays_with_the_original_strip(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, _) = virtual_input_shell(cx, 0);
    let frame = canvas_frame(&view, cx);
    let mut strips = frame
        .world
        .nodes
        .iter()
        .zip(&frame.nodes)
        .filter(|(_, layout)| layout.virtual_fader);
    let (source, a) = strips.next().unwrap();
    let (_, b) = strips.next().unwrap();
    let p = frame.window_rect(a.knobs[0].dial).center();
    let q = frame.window_rect(b.knobs[0].dial).center();
    let travel = a.meter.size.height * 0.04;
    cx.simulate_mouse_move(p, None, Modifiers::default());
    touchpad(cx, p, TouchPhase::Started, 0., -travel);
    render(cx);
    touchpad(cx, q, TouchPhase::Moved, 0., -travel);
    touchpad(cx, q, TouchPhase::Ended, 0., 0.);
    render(cx);
    view.read_with(cx, |shell, cx| {
        let sent: Vec<_> = shell
            .state
            .read(cx)
            .dispatched
            .iter()
            .filter_map(|request| match request {
                AppRequest::EditGraph(GraphEdit::SetStripGain { node, gain }) => {
                    Some((*node, *gain))
                }
                _ => None,
            })
            .collect();
        let id = source.node_id.unwrap();
        assert_eq!(sent.len(), 2);
        assert!(sent.iter().all(|(node, _)| *node == id));
        let value = source.knobs[0].position + 0.08;
        assert_close(KnobControl::VirtualInputGain.position(sent[1].1), value);
        let painted = shell.graph_view.canvas_frame.read().unwrap();
        assert_close(painted.fader_value(source).unwrap(), value);
        assert_eq!(painted.camera, frame.camera);
    });
    finish_service(runtime);
}

/// The fader renders a frame without panicking and its readout carries the
/// bare dB text the painter draws above the strip.
#[gpui_kit::test]
fn the_media_fader_renders_and_labels_its_readout(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, node, _, _) = media_fader_rig(cx);
    render(cx);
    let frame = canvas_frame(&view, cx);
    let (card, layout) = frame
        .world
        .nodes
        .iter()
        .zip(&frame.nodes)
        .find(|(card, _)| card.node_id == Some(node))
        .expect("media card in the frame");
    assert_eq!(card.knobs[0].value_text, "+0.0", "unity reads as +0.0");
    assert_eq!(card.knobs[0].label, "Gain");
    assert!(layout.output_fader && !layout.virtual_fader);
    finish_service(runtime);
}
