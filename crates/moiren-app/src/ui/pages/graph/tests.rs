use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    AppContext, Bounds, Entity, Modifiers, MouseButton, PinchEvent, Pixels, Point, ScrollDelta,
    ScrollWheelEvent, TouchPhase, VisualTestContext, point, px, size,
};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::ui::UiState;
use crate::ui::pages;
use crate::ui::pages::graph::graph_canvas::{CanvasFrame, CanvasWorld};
use crate::ui::shell::test_harness::{
    finish_service, initial_projection, settle_panels, shell_with_state, spawn_service, test_shell,
    test_shell_with, wait_for, wait_until,
};
use crate::ui::shell::{Camera, StudioShell};

#[cfg(windows)]
mod application_fader;
mod ducker;
mod expander;
mod media_card;
mod media_clear;
mod media_cover;
mod media_drag;
mod media_drop;
mod media_fader;
mod media_import;
mod media_inspector;
mod media_live;
mod media_playlist_menu;
mod media_scrollbar;
mod media_seek;
mod media_tooltip;
mod plugins;

fn render(cx: &mut VisualTestContext) -> Bounds<Pixels> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.find("graph-canvas-input").bounds()
    })
}

fn canvas_frame(view: &Entity<StudioShell>, cx: &mut VisualTestContext) -> CanvasFrame {
    let bounds = render(cx);
    view.update(cx, |shell, cx| {
        let world = CanvasWorld::positioned(
            &shell.state.read(cx).snapshot,
            &shell.graph_view.node_positions,
            &shell.graph_view.source_classes,
        );
        CanvasFrame::new(std::sync::Arc::new(world), shell.graph_view.camera, bounds)
    })
}

fn node_position(frame: &CanvasFrame, index: usize) -> Point<Pixels> {
    let card = frame.nodes[index].card;
    frame.bounds.origin
        + point(
            px(card.origin.x + card.size.width / 2.),
            px(card.origin.y + 20. * frame.camera.zoom),
        )
}

/// Dispatch an `AddNode` edit and wait for the service to acknowledge it.
fn add_node(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    kind: moiren_core::graph::NodeKind,
) -> moiren_core::graph::NodeId {
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(crate::service::AppRequest::EditGraph(
                crate::service::GraphEdit::AddNode { kind, channels: 2 },
            ));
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
                .find(|node| node.kind() == kind)
                .map(|node| node.id())
        })
    })
}

fn wire_position(frame: &CanvasFrame, index: usize) -> Point<Pixels> {
    let geometry = &frame.wires[index];
    let middle = geometry.points.len() / 2;
    let midpoint = if geometry.points.len() == 2 {
        let [start, end] = geometry.points.as_slice() else {
            unreachable!()
        };
        ((start.0 + end.0) / 2., (start.1 + end.1) / 2.)
    } else {
        geometry.points[middle]
    };
    frame.bounds.origin + point(px(midpoint.0), px(midpoint.1))
}

fn assert_close(actual: f32, expected: f32) {
    assert!((actual - expected).abs() < 0.01, "{actual} != {expected}");
}

fn wait_for_graph(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    predicate: impl Fn(&crate::service::GraphSnapshot) -> bool,
) {
    wait_until(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            predicate(&shell.state.read(cx).snapshot.graph)
        })
    });
    render(cx);
}

#[gpui_kit::test]
fn graph_port_drag_connects_real_topology_in_both_directions(cx: &mut gpui_kit::TestAppContext) {
    use crate::service::{AppRequest, GraphEdit};
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        shell.graph_view.camera = Camera {
            pan_x: 50.,
            pan_y: 90.,
            zoom: 0.89,
            adjusted: true,
        };
        cx.notify();
    });
    settle_panels(cx);
    for reverse in [false, true] {
        let (edge, source, destination) = view.update(cx, |shell, cx| {
            let edge = &shell.state.read(cx).snapshot.graph.graph.edges()[0];
            (edge.id(), edge.src_port(), edge.dst_port())
        });
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| {
                state.dispatch(AppRequest::EditGraph(GraphEdit::Disconnect(edge)))
            });
        });
        wait_for_graph(&view, cx, |graph| graph.graph.edges().len() == 2);
        if reverse {
            view.update(cx, |shell, cx| {
                shell.graph_view.camera.adjusted = false;
                cx.notify();
            });
        }
        let frame = canvas_frame(&view, cx);
        let (source_index, destination_index, input_index) = view.update(cx, |shell, cx| {
            let graph = &shell.state.read(cx).snapshot.graph.graph;
            let source_node = graph
                .nodes()
                .iter()
                .find(|node| node.outputs().iter().any(|port| port.id() == source))
                .unwrap();
            let destination_node = graph
                .nodes()
                .iter()
                .find(|node| node.inputs().iter().any(|port| port.id() == destination))
                .unwrap();
            (
                frame
                    .world
                    .nodes
                    .iter()
                    .position(|node| node.id == format!("{:?}", source_node.id()))
                    .unwrap(),
                frame
                    .world
                    .nodes
                    .iter()
                    .position(|node| node.id == format!("{:?}", destination_node.id()))
                    .unwrap(),
                destination_node
                    .inputs()
                    .iter()
                    .position(|port| port.id() == destination)
                    .unwrap(),
            )
        });
        let position = |anchor: (f32, f32)| frame.bounds.origin + point(px(anchor.0), px(anchor.1));
        let output = position(frame.nodes[source_index].outputs[0]);
        let input = position(frame.nodes[destination_index].inputs[input_index]);
        let (start, end) = if reverse {
            (input, output)
        } else {
            (output, input)
        };
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::default());
        render(cx);
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
        wait_for_graph(&view, cx, |graph| {
            graph
                .graph
                .edges()
                .iter()
                .any(|edge| edge.src_port() == source && edge.dst_port() == destination)
        });
        let after = canvas_frame(&view, cx);
        assert!(after.camera.adjusted);
        assert_close(after.camera.pan_x, frame.camera.pan_x);
        assert_close(after.camera.pan_y, frame.camera.pan_y);
        assert_close(after.camera.zoom, frame.camera.zoom);
        for before in &frame.world.nodes {
            let node = after
                .world
                .nodes
                .iter()
                .find(|node| node.id == before.id)
                .unwrap();
            assert_close(node.x, before.x);
            assert_close(node.y, before.y);
        }
    }
    finish_service(runtime);
}

#[gpui_kit::test]
fn graph_port_drag_onto_occupied_input_displaces_the_old_edge(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    settle_panels(cx);
    // The default rig wires source -> gain -> pan -> sink; pan's input is
    // fed by gain. Dragging source's output onto it must reroute pan's
    // input in one step instead of faulting (design 18 A1).
    let frame = canvas_frame(&view, cx);
    let (source_output, pan_input) = view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        let source = &graph.nodes()[0];
        let pan = &graph.nodes()[2];
        (source.outputs()[0].id(), pan.inputs()[0].id())
    });
    let (source_index, pan_index) = view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        let source_node = graph.nodes()[0].id();
        let pan_node = graph.nodes()[2].id();
        (
            frame
                .world
                .nodes
                .iter()
                .position(|node| node.id == format!("{:?}", source_node))
                .unwrap(),
            frame
                .world
                .nodes
                .iter()
                .position(|node| node.id == format!("{:?}", pan_node))
                .unwrap(),
        )
    });
    let position = |anchor: (f32, f32)| frame.bounds.origin + point(px(anchor.0), px(anchor.1));
    let from = position(frame.nodes[source_index].outputs[0]);
    let to = position(frame.nodes[pan_index].inputs[0]);
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::default());
    render(cx);
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
    wait_for_graph(&view, cx, |graph| {
        graph
            .graph
            .edges()
            .iter()
            .any(|edge| edge.src_port() == source_output && edge.dst_port() == pan_input)
    });
    view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        assert_eq!(graph.edges().len(), 3);
        assert!(
            !graph
                .edges()
                .iter()
                .any(|edge| edge.dst_port() == pan_input && edge.src_port() != source_output)
        );
        assert!(shell.state.read(cx).snapshot.graph.faults.is_empty());
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn graph_bus_body_adds_inputs_but_port_replaces_and_dragging_off_removes(
    cx: &mut gpui_kit::TestAppContext,
) {
    use moiren_core::graph::NodeKind;
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    let bus = add_node(&view, cx, NodeKind::Bus);
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        let ids: Vec<_> = shell
            .state
            .read(cx)
            .snapshot
            .graph
            .graph
            .nodes()
            .iter()
            .map(|node| node.id())
            .collect();
        for (id, position) in ids.into_iter().zip([
            (30., 30.),
            (420., 30.),
            (810., 30.),
            (30., 350.),
            (575., 350.),
        ]) {
            shell.graph_view.node_positions.insert(id, position);
        }
        shell.graph_view.camera = Camera {
            zoom: 0.73,
            adjusted: true,
            ..Default::default()
        };
        cx.notify();
    });
    settle_panels(cx);
    let bus_index = |frame: &CanvasFrame| {
        frame
            .world
            .nodes
            .iter()
            .position(|node| node.node_id == Some(bus))
            .unwrap()
    };
    let drag = |cx: &mut VisualTestContext, from, to| {
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::default());
        render(cx);
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
    };
    let routed = |snapshot: &crate::service::GraphSnapshot, count| {
        snapshot.graph.get_node(bus).unwrap().inputs().len() == count
            && snapshot
                .graph
                .edges()
                .iter()
                .filter(|edge| edge.dst() == bus)
                .count()
                == count
    };
    assert!(
        canvas_frame(&view, cx)
            .world
            .nodes
            .iter()
            .find(|node| node.node_id == Some(bus))
            .unwrap()
            .input_ports
            .is_empty()
    );
    for index in 0..2 {
        let frame = canvas_frame(&view, cx);
        let card = frame.nodes[bus_index(&frame)].card;
        let anchor = frame.nodes[index].outputs[0];
        drag(
            cx,
            frame.bounds.origin + point(px(anchor.0), px(anchor.1)),
            frame.bounds.origin
                + point(
                    px(card.origin.x + card.size.width / 2.),
                    px(card.origin.y + card.size.height / 2.),
                ),
        );
        wait_for_graph(&view, cx, |snapshot| routed(snapshot, index + 1));
    }
    let frame = canvas_frame(&view, cx);
    let bus_index = bus_index(&frame);
    let first = frame.world.nodes[bus_index].input_ports[0].id;
    let second = frame.world.nodes[bus_index].input_ports[1].id;
    let replacement = frame.world.nodes[2].output_ports[0].id;
    let window = |anchor: (f32, f32)| frame.bounds.origin + point(px(anchor.0), px(anchor.1));
    let target = window(frame.nodes[bus_index].inputs[0]);
    drag(cx, window(frame.nodes[2].outputs[0]), target);
    wait_for_graph(&view, cx, |snapshot| {
        routed(snapshot, 2)
            && snapshot
                .graph
                .edges()
                .iter()
                .any(|edge| edge.src_port() == replacement && edge.dst_port() == first)
    });

    let void = frame.bounds.origin + point(px(40.), frame.bounds.size.height - px(40.));
    drag(cx, target, void);
    wait_for_graph(&view, cx, |snapshot| {
        routed(snapshot, 1) && snapshot.graph.get_port(first).is_err()
    });
    let frame = canvas_frame(&view, cx);
    assert_eq!(frame.world.nodes[bus_index].input_ports[0].id, second);
    finish_service(runtime);
}

#[gpui_kit::test]
fn graph_connection_drop_on_node_body_connects(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    settle_panels(cx);
    // Dragging source's output and releasing over the middle of pan's card
    // must resolve to pan's input and displace the gain -> pan edge, no
    // port-dot precision required (design 18 A2).
    let frame = canvas_frame(&view, cx);
    let (source_output, pan_input) = view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        let source = &graph.nodes()[0];
        let pan = &graph.nodes()[2];
        (source.outputs()[0].id(), pan.inputs()[0].id())
    });
    let source_anchor = frame.nodes[0].outputs[0];
    let pan_card = frame.nodes[2].card;
    let from = frame.bounds.origin + point(px(source_anchor.0), px(source_anchor.1));
    let body = frame.bounds.origin
        + point(
            px(pan_card.origin.x + pan_card.size.width / 2.),
            px(pan_card.origin.y + pan_card.size.height / 3.),
        );
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(body, Some(MouseButton::Left), Modifiers::default());
    render(cx);
    cx.simulate_mouse_up(body, MouseButton::Left, Modifiers::default());
    wait_for_graph(&view, cx, |graph| {
        graph
            .graph
            .edges()
            .iter()
            .any(|edge| edge.src_port() == source_output && edge.dst_port() == pan_input)
    });
    view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        assert_eq!(graph.edges().len(), 3);
        assert!(
            graph
                .edges()
                .iter()
                .all(|edge| edge.dst_port() != pan_input || edge.src_port() == source_output)
        );
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn graph_connection_cycle_drop_on_node_body_is_rejected(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    settle_panels(cx);
    // Pan's output into gain's body closes pan -> gain -> pan; the hover
    // verdict is Cycles and the release must not dispatch anything.
    let frame = canvas_frame(&view, cx);
    let pan_anchor = frame.nodes[2].outputs[0];
    let gain_card = frame.nodes[1].card;
    let from = frame.bounds.origin + point(px(pan_anchor.0), px(pan_anchor.1));
    let body = frame.bounds.origin
        + point(
            px(gain_card.origin.x + gain_card.size.width / 2.),
            px(gain_card.origin.y + gain_card.size.height / 3.),
        );
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(body, Some(MouseButton::Left), Modifiers::default());
    render(cx);
    view.update(cx, |shell, _| {
        assert!(shell.graph_gestures.connection_drag.is_some());
    });
    cx.simulate_mouse_up(body, MouseButton::Left, Modifiers::default());
    view.update(cx, |shell, cx| {
        assert!(shell.graph_gestures.connection_drag.is_none());
        assert!(!shell.state.read(cx).pending_request);
        assert_eq!(shell.state.read(cx).snapshot.graph.graph.edges().len(), 3);
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn graph_fader_wheel_track_click_grab_and_reset_leave_camera_unchanged(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        shell.graph_view.camera = Camera {
            pan_x: 100.,
            pan_y: 80.,
            zoom: 0.89,
            adjusted: true,
        };
        cx.notify();
    });
    settle_panels(cx);
    let before = canvas_frame(&view, cx);
    use crate::ui::pages::graph::graph_canvas::{FaderAxis, KnobControl};

    // The default rig starts its gain fader at digital zero.
    let dial = before.nodes[1].knobs[0].dial;
    let dial_center = before.bounds.origin
        + point(
            px(dial.origin.x + dial.size.width / 2.),
            px(dial.origin.y + dial.size.height / 2.),
        );
    let gain_node = view.update(cx, |shell, cx| {
        shell.state.read(cx).snapshot.graph.nodes[1].id
    });
    assert_eq!(
        view.update(cx, |shell, cx| shell
            .state
            .read(cx)
            .snapshot
            .graph
            .node(gain_node)
            .unwrap()
            .gain),
        0.
    );
    assert_eq!(
        before.world.nodes[1].knobs.len(),
        1,
        "the gain card projects its fader"
    );

    // Wheel-up over the track steps the value up one dB from digital zero
    // and never reaches the canvas zoom policy.
    cx.simulate_mouse_move(dial_center, None, Modifiers::default());
    cx.simulate_event(ScrollWheelEvent {
        position: dial_center,
        delta: ScrollDelta::Lines(point(0., 1.)),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
    });
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(gain_node)
            .is_some_and(|entry| entry.gain > 0.0011)
    });
    let after_wheel = canvas_frame(&view, cx);
    assert_close(after_wheel.camera.zoom, 0.89);
    assert_close(after_wheel.camera.pan_x, before.camera.pan_x);
    assert_close(after_wheel.camera.pan_y, before.camera.pan_y);

    let axis = FaderAxis::new(
        f32::from(before.bounds.origin.x) + dial.origin.x,
        dial.size.width,
        before.nodes[1].scale,
    );
    let position = |fraction| point(px(axis.center(fraction)), dial_center.y);
    let gain_at = |fraction| 10_f64.powf(KnobControl::GainLevel.value_at(fraction) / 20.);
    let matches_gain = |graph: &crate::service::GraphSnapshot, expected: f64| {
        graph
            .node(gain_node)
            .is_some_and(|entry| (entry.gain - expected).abs() < 1e-5_f64)
    };

    // A track press sets the value. Grabbing the visible cap off-center
    // keeps that same offset during the horizontal drag.
    cx.simulate_click(position(0.5), Modifiers::default());
    wait_for_graph(&view, cx, |graph| matches_gain(graph, gain_at(0.5)));
    let separate_clicks = |cx: &mut VisualTestContext| {
        view.update(cx, |shell, _| {
            shell.element_double_clicked(StudioShell::element_key("test", "unrelated press"));
        });
    };
    separate_clicks(cx);
    let grip = point(px(5.), px(0.));
    let release = position(0.65) + grip;
    cx.simulate_mouse_down(
        position(0.5) + grip,
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.simulate_mouse_move(release, Some(MouseButton::Left), Modifiers::default());
    render(cx);
    cx.simulate_mouse_up(release, MouseButton::Left, Modifiers::default());
    wait_for_graph(&view, cx, |graph| matches_gain(graph, gain_at(0.65)));

    // Double-click resets to the control's default: unity gain.
    separate_clicks(cx);
    cx.simulate_mouse_down(dial_center, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(dial_center, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_down(dial_center, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(dial_center, MouseButton::Left, Modifiers::default());
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(gain_node)
            .is_some_and(|entry| (entry.gain - 1.).abs() < 1e-6)
    });
    let after = canvas_frame(&view, cx);
    assert_close(after.camera.zoom, 0.89);
    let moved = after
        .world
        .nodes
        .iter()
        .find(|node| node.node_id == Some(gain_node))
        .unwrap();
    let original = before
        .world
        .nodes
        .iter()
        .find(|node| node.node_id == Some(gain_node))
        .unwrap();
    assert_close(moved.x, original.x);
    assert_close(moved.y, original.y);
    finish_service(runtime);
}

#[gpui_kit::test]
fn graph_backspace_removes_selected_node_and_its_edges(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    let frame = canvas_frame(&view, cx);
    let node = frame.world.nodes[1].id.clone();
    cx.simulate_click(node_position(&frame, 1), Modifiers::default());
    render(cx);
    cx.simulate_keystrokes("backspace");
    wait_for_graph(&view, cx, |graph| graph.nodes.len() == 3);
    view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        assert!(
            graph
                .nodes()
                .iter()
                .all(|id| format!("{:?}", id.id()) != node)
        );
        assert!(graph.edges().iter().all(|edge| {
            format!("{:?}", edge.src()) != node && format!("{:?}", edge.dst()) != node
        }));
        assert!(shell.selection.node.is_none());
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn graph_delete_keeps_selection_when_the_service_cannot_queue_it(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    let frame = canvas_frame(&view, cx);
    let selected = frame.world.nodes[1].node_id.expect("projected node id");
    cx.simulate_click(node_position(&frame, 1), Modifiers::default());
    render(cx);
    finish_service(runtime);
    cx.simulate_keystrokes("backspace");
    view.update(cx, |shell, cx| {
        assert_eq!(shell.selection.node, Some(selected));
        assert_eq!(shell.state.read(cx).snapshot.graph.nodes.len(), 4);
        assert!(shell.state.read(cx).dispatch_error.is_some());
    });
}

#[gpui_kit::test]
fn graph_backspace_in_node_name_edits_text_without_removing_node(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    let frame = canvas_frame(&view, cx);
    cx.simulate_click(node_position(&frame, 1), Modifiers::default());
    render(cx);
    // Enter the inline rename mode by clicking the name display; the editor
    // replaces the heading in place.
    cx.update(|window, cx| window.click("node-name-rename", cx));
    render(cx);
    cx.update(|window, cx| {
        view.update(cx, |shell, cx| {
            shell
                .inspector
                .read(cx)
                .node_name
                .clone()
                .update(cx, |input, cx| input.set_value("Rename me", window, cx));
        });
        window.click("node-name", cx);
    });
    cx.simulate_keystrokes("ctrl-a backspace");
    view.update(cx, |shell, cx| {
        assert_eq!(shell.state.read(cx).snapshot.graph.nodes.len(), 4);
        assert!(shell.selection.node.is_some());
        assert_eq!(shell.inspector.read(cx).node_name.read(cx).value().as_str(), "");
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn graph_port_drag_cancel_and_invalid_targets_preserve_topology(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    let frame = canvas_frame(&view, cx);
    let position = |anchor: (f32, f32)| frame.bounds.origin + point(px(anchor.0), px(anchor.1));
    let output = position(frame.nodes[0].outputs[0]);
    let other_output = position(frame.nodes[1].outputs[0]);
    let background = frame.bounds.origin + point(px(80.), px(20.));
    for target in [
        other_output,
        background,
        frame.bounds.origin - point(px(10.), px(10.)),
    ] {
        cx.simulate_mouse_down(output, MouseButton::Left, Modifiers::default());
        view.update(cx, |shell, _| {
            assert!(shell.graph_gestures.connection_drag.is_some())
        });
        cx.simulate_mouse_move(target, Some(MouseButton::Left), Modifiers::default());
        render(cx);
        cx.simulate_mouse_up(target, MouseButton::Left, Modifiers::default());
        view.update(cx, |shell, cx| {
            assert!(shell.graph_gestures.connection_drag.is_none());
            assert!(!shell.state.read(cx).pending_request);
            assert_eq!(shell.state.read(cx).snapshot.graph.graph.edges().len(), 3);
        });
    }
    cx.simulate_mouse_down(output, MouseButton::Left, Modifiers::default());
    render(cx);
    cx.simulate_keystrokes("escape");
    cx.simulate_mouse_up(
        position(frame.nodes[1].inputs[0]),
        MouseButton::Left,
        Modifiers::default(),
    );
    view.update(cx, |shell, cx| {
        assert!(shell.graph_gestures.connection_drag.is_none());
        assert!(!shell.state.read(cx).pending_request);
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn graph_delete_disconnects_selected_wire_without_removing_nodes(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    let frame = canvas_frame(&view, cx);
    cx.simulate_click(wire_position(&frame, 0), Modifiers::default());
    render(cx);
    view.update(cx, |shell, _| {
        assert!(
            shell.selection.route.is_some(),
            "wire must be selected before deletion"
        );
    });
    cx.simulate_keystrokes("delete");
    wait_for_graph(&view, cx, |graph| graph.graph.edges().len() == 2);
    view.update(cx, |shell, cx| {
        assert_eq!(shell.state.read(cx).snapshot.graph.nodes.len(), 4);
        assert!(shell.selection.route.is_none());
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn compressor_inspector_edits_only_its_selected_node_and_hides_on_other_selection(
    cx: &mut gpui_kit::TestAppContext,
) {
    use crate::service::GraphEdit;
    use moiren_core::graph::NodeKind;
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(crate::service::AppRequest::EditGraph(GraphEdit::AddNode {
                kind: NodeKind::Compressor,
                channels: 2,
            }))
        })
    });
    // Both waits below share the original single 3s budget.
    let budget = Instant::now() + Duration::from_secs(3);
    let id = wait_for(budget.saturating_duration_since(Instant::now()), || {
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
                .find(|node| node.kind() == NodeKind::Compressor)
                .map(|node| node.id())
        })
    });
    view.update(cx, |shell, cx| {
        shell.selection.node = Some(id);
        shell.chrome.inspector_open = true;
        cx.notify();
    });
    render(cx);
    cx.update(|window, cx| {
        assert!(window.find("compressor-1").visible());
        assert!(window.try_find("compressor-input-0").is_none());
        window.click("compressor-1", cx);
        window.render_frame(cx);
    });
    cx.update(|window, cx| {
        view.update(cx, |shell, cx| {
            assert!(shell.inspector.read(cx).dials.editing.is_some());
            let input = shell.inspector.read(cx).dials.input.clone();
            input.update(cx, |state, cx| {
                state.set_value("-30", window, cx);
                cx.emit(gpui_kit::component::input::InputEvent::PressEnter {
                    secondary: false,
                    shift: false,
                });
            });
        });
    });
    let remaining = budget.saturating_duration_since(Instant::now());
    wait_until(remaining, || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell
                .state
                .read(cx)
                .snapshot
                .graph
                .node(id)
                .unwrap()
                .compressor
                .threshold_db
                == -30.
        })
    });
    view.update(cx, |shell, cx| {
        let snapshot = &shell.state.read(cx).snapshot.graph;
        assert!(
            snapshot
                .nodes
                .iter()
                .filter(|node| node.id != id)
                .all(|node| node.compressor == Default::default())
        );
        let gain = snapshot
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == NodeKind::Gain)
            .unwrap()
            .id();
        shell.selection.node = Some(gain);
        cx.notify();
    });
    render(cx);
    cx.update(|window, _| assert!(window.try_find("compressor-1").is_none()));
    finish_service(runtime);
}

#[gpui_kit::test]
fn inspector_hosts_the_headline_visualization_for_eq_and_dynamics(
    cx: &mut gpui_kit::TestAppContext,
) {
    use moiren_core::graph::NodeKind;
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    // The EQ inspector hosts the draggable curve editor and the Q readout.
    let eq = add_node(&view, cx, NodeKind::Eq);
    view.update(cx, |shell, cx| {
        shell.selection.node = Some(eq);
        shell.chrome.inspector_open = true;
        cx.notify();
    });
    render(cx);
    cx.update(|window, _| {
        assert!(window.find("eq-editor").visible());
        assert!(window.find("eq-q-dial").visible());
    });
    cx.update(|window, cx| window.click("eq-add-band", cx));
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(eq)
            .and_then(|entry| entry.builtin.eq())
            .is_some_and(|settings| settings.bands.len() == 2)
    });
    render(cx);
    cx.update(|window, cx| {
        assert!(window.find("eq-frequency-1-dial").visible());
        window.click("eq-toggle-band", cx);
    });
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(eq)
            .and_then(|entry| entry.builtin.eq())
            .is_some_and(|settings| !settings.bands[1].enabled)
    });
    // The dynamics family hosts the static transfer curve instead.
    let compressor = add_node(&view, cx, NodeKind::Compressor);
    view.update(cx, |shell, cx| {
        shell.selection.node = Some(compressor);
        cx.notify();
    });
    render(cx);
    cx.update(|window, _| {
        assert!(window.find("dynamics-curve").visible());
        assert!(window.try_find("eq-editor").is_none());
    });
    // A node kind without a headline keeps the inspector unchanged.
    let gain = add_node(&view, cx, NodeKind::Gain);
    view.update(cx, |shell, cx| {
        shell.selection.node = Some(gain);
        cx.notify();
    });
    render(cx);
    cx.update(|window, _| {
        assert!(window.try_find("dynamics-curve").is_none());
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn recorder_library_spawn_paints_strip_and_inspector_without_panicking(
    cx: &mut gpui_kit::TestAppContext,
) {
    use moiren_core::graph::NodeKind;

    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    // The recorder template sits below the fold of the default library
    // viewport; scroll the library panel to reveal it.
    render(cx);
    cx.update(|window, cx| {
        window.scroll(
            "node-library-scroll",
            ScrollDelta::Pixels(point(px(0.), px(-1200.))),
            cx,
        )
    });
    render(cx);
    cx.update(|window, cx| window.click("add-Recorder", cx));
    let id = wait_for(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
        });
        render(cx);
        view.update(cx, |shell, cx| {
            let state = shell.state.read(cx);
            state
                .snapshot
                .graph
                .graph
                .nodes()
                .iter()
                .find(|node| node.kind() == NodeKind::Recorder)
                .map(|node| node.id())
        })
    });
    // The spawn selects the node, so the inspector mounts the recorder
    // controls (transport, format selector, directory, buffer) immediately.
    render(cx);
    cx.update(|window, _| {
        assert!(window.find("recorder-start").visible());
        assert!(window.find("recorder-format-wav").visible());
        assert!(window.find("recorder-format-mp3").visible());
        assert!(window.find("recorder-directory").visible());
        assert!(window.find("recorder-elapsed").visible());
        assert!(window.find("recorder-remaining").visible());
        assert!(window.try_find("recorder-stop").is_none());
        // The redesign's section skeleton: the transport mirror rides right
        // under the status header, then the SESSION, OUTPUT, and BUFFER
        // group headers stack in order.
        let status = window.find("recorder-status").bounds();
        let transport = window.find("recorder-transport").bounds();
        let session = window.find("recorder-group-session").bounds();
        let output = window.find("recorder-group-output").bounds();
        let buffer = window.find("recorder-group-buffer").bounds();
        let expand = window.find("recorder-expand").bounds();
        assert!(expand.right() <= buffer.right());
        assert!(
            transport.origin.y > status.origin.y,
            "the quick transport follows the status header"
        );
        assert!(session.origin.y > transport.origin.y);
        assert!(output.origin.y > session.origin.y);
        assert!(buffer.origin.y > output.origin.y);
    });
    // Switching the format preference must repaint the selector, persist, and
    // mount the encoding knobs: bitrate ladder for CBR, quality for VBR.
    cx.update(|window, cx| window.click("recorder-format-mp3", cx));
    render(cx);
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.recording_format(),
            crate::service::RecordingFormat::Mp3
        );
        assert_eq!(shell.recording_mp3().bitrate_kbps, 256);
    });
    cx.update(|window, cx| window.click("recorder-mp3-bitrate-up", cx));
    render(cx);
    view.update(cx, |shell, _| {
        assert_eq!(shell.recording_mp3().bitrate_kbps, 320);
    });
    cx.update(|window, cx| window.click("recorder-mp3-vbr", cx));
    render(cx);
    cx.update(|window, _| assert!(window.find("recorder-mp3-quality-up").visible()));
    cx.update(|window, cx| window.click("recorder-mp3-quality-up", cx));
    render(cx);
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.recording_mp3().mode,
            moiren_engine::recorder::Mp3Mode::Vbr { quality: 3 }
        );
    });
    // FLAC mounts its own knob group: the level stepper walks 0..=8 and
    // persists like every other preference-level setting.
    cx.update(|window, cx| window.click("recorder-format-flac", cx));
    render(cx);
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.recording_format(),
            crate::service::RecordingFormat::Flac
        );
        assert_eq!(shell.recording_flac().level, 5);
    });
    cx.update(|window, cx| window.click("recorder-flac-level-up", cx));
    render(cx);
    view.update(cx, |shell, _| {
        assert_eq!(shell.recording_flac().level, 6);
    });
    // Starting without a native backend surfaces the fallback error instead
    // of panicking; the recording domain entry keeps the node usable.
    cx.update(|window, cx| window.click("recorder-start", cx));
    wait_for(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
        });
        Some(view.update(cx, |shell, cx| {
            shell
                .state
                .read(cx)
                .snapshot
                .recordings
                .iter()
                .any(|entry| {
                    entry.node == id
                        && matches!(entry.phase, crate::service::RecordingPhase::Failed)
                })
        }))
    });
    render(cx);
    finish_service(runtime);
}

/// The failed session's diagnostic renders in its wash container: padded
/// past the bare text line, between the status header and the SESSION group.
/// The core driver's fallback start records a graph fault rather than a
/// session entry, so the failed entry is crafted directly.
#[gpui_kit::test]
fn failed_recorder_session_wraps_the_diagnostic_in_its_wash_container(
    cx: &mut gpui_kit::TestAppContext,
) {
    use moiren_core::graph::NodeKind;

    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1200.))));
    let id = add_node(&view, cx, NodeKind::Recorder);
    view.update(cx, |shell, cx| {
        shell.selection.nodes.clear();
        shell.selection.node = Some(id);
        cx.notify();
    });
    render(cx);
    finish_service(runtime);
    // The crafted failure: a raw diagnostic, three dropped frames, no file.
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            let snapshot = Arc::make_mut(&mut state.snapshot);
            snapshot.recordings.push(crate::service::RecordingSnapshot {
                node: id,
                phase: crate::service::RecordingPhase::Failed,
                file_name: String::new(),
                path: std::path::PathBuf::new(),
                sample_rate: 0,
                recorded_secs: 0,
                remaining_secs: None,
                dropped_frames: 3,
                error: Some("audio engine is not running".into()),
            });
        });
        cx.notify();
    });
    render(cx);
    cx.update(|window, _| {
        let error = window.find("recorder-error");
        assert!(
            error.visible(),
            "the failed session surfaces its diagnostic"
        );
        let padded = px(crate::ui::theme::TEXT_SM) + px(2. * crate::ui::theme::SPACE_2);
        assert!(
            error.bounds().size.height >= padded,
            "the diagnostic sits in its padded container: {:?}",
            error.bounds()
        );
        let status = window.find("recorder-status").bounds();
        let transport = window.find("recorder-transport").bounds();
        let session = window.find("recorder-group-session").bounds();
        assert!(
            error.bounds().origin.y > status.origin.y,
            "the error block follows the status header"
        );
        assert!(
            error.bounds().origin.y < transport.origin.y,
            "the error block precedes the quick transport"
        );
        assert!(
            error.bounds().origin.y < session.origin.y,
            "the error block precedes the SESSION group"
        );
    });
}

#[gpui_kit::test]
fn builtin_library_creation_opens_real_inspector_controls_and_updates_candidate_state(
    cx: &mut gpui_kit::TestAppContext,
) {
    use moiren_core::graph::NodeKind;

    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));

    cx.update(|window, cx| window.click("add-Parametric EQ", cx));
    let id = wait_for(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
        });
        render(cx);
        view.update(cx, |shell, cx| {
            let state = shell.state.read(cx);
            state
                .snapshot
                .graph
                .graph
                .nodes()
                .iter()
                .find(|node| node.kind() == NodeKind::Eq)
                .map(|node| node.id())
        })
    });

    cx.update(|window, cx| {
        assert!(window.find("eq-frequency-dial").visible());
        window.click("eq-frequency", cx);
        window.render_frame(cx);
        view.update(cx, |shell, cx| {
            assert!(shell.inspector.read(cx).dials.editing.is_some());
            let input = shell.inspector.read(cx).dials.input.clone();
            input.update(cx, |input, cx| {
                input.set_value("1100 Hz", window, cx);
                cx.emit(gpui_kit::component::input::InputEvent::PressEnter {
                    secondary: false,
                    shift: false,
                });
            });
        });
    });
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(id)
            .and_then(|node| node.builtin.eq())
            .is_some_and(|settings| settings.bands[0].frequency_hz == 1_100.)
    });
    view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph;
        assert_eq!(graph.active_revision, None);
        assert_eq!(
            graph.node(id).unwrap().builtin.eq().unwrap().bands[0].frequency_hz,
            1_100.
        );
    });

    finish_service(runtime);
}

/// Publishes the deterministic class catalog: two input rows (one physical,
/// one owned by a VAD export) and one process. Replaces the tables so the
/// assertions hold regardless of the host machine's real devices.
fn publish_class_catalog(view: &Entity<StudioShell>, cx: &mut VisualTestContext) {
    publish_snapshot(view, cx, |snapshot| {
        let catalog = Arc::make_mut(&mut snapshot.catalog);
        catalog.inputs = vec![
            crate::service::DeviceRow {
                endpoint_id: "probe-mic".into(),
                name: "Probe mic".into(),
            },
            crate::service::DeviceRow {
                endpoint_id: "probe-vad".into(),
                name: "Probe VAD".into(),
            },
        ];
        catalog.vad_endpoints.insert(
            moiren_engine::node::VirtualEndpointId::from_bytes([0x42; 16]),
            "probe-vad".into(),
        );
    });
}

/// Clicks a library card and waits for the spawned Source node (the one
/// beyond the rig's own sources), selected with its inspector mounted.
fn spawn_source_template(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    card: &str,
) -> moiren_core::graph::NodeId {
    use moiren_core::graph::NodeKind;
    let before: Vec<_> = view.update(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .graph
            .nodes()
            .iter()
            .filter(|node| node.kind() == NodeKind::Source)
            .map(|node| node.id())
            .collect()
    });
    cx.update(|window, cx| window.click(gpui_kit::SharedString::from(card), cx));
    wait_for(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
        });
        render(cx);
        view.update(cx, |shell, cx| {
            let spawned: Vec<_> = shell
                .state
                .read(cx)
                .snapshot
                .graph
                .graph
                .nodes()
                .iter()
                .filter(|node| node.kind() == NodeKind::Source && !before.contains(&node.id()))
                .map(|node| node.id())
                .collect();
            (spawned.len() == 1).then(|| spawned[0])
        })
    })
}

/// The OBS-style split's full chain (2026-11-13): clicking the Virtual
/// device card spawns a Source node, auto-selects it, mounts its inspector,
/// and the picker offers only virtual rows — never physical, process, or
/// tone entries. Binding the VAD row lands a physical binding to the owned
/// endpoint, and clearing pins the class so the node stays virtual.
#[gpui_kit::test]
fn virtual_device_template_spawns_a_class_filtered_source_picker(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    render(cx);
    let id = spawn_source_template(&view, cx, "add-Virtual device");
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.graph_view.source_classes.get(&id),
            Some(&super::node_catalog::SourceClass::Virtual)
        );
    });
    publish_class_catalog(&view, cx);
    cx.update(|window, _| {
        assert!(
            window.find("create-virtual-playback").visible(),
            "the source can create its own playback device"
        );
        assert!(
            window.try_find("bind-input-probe-mic").is_none(),
            "physical rows stay out of the virtual class"
        );
        assert!(
            window.try_find("bind-tone").is_none(),
            "the generator belongs to tone nodes only"
        );
        assert!(window.try_find("refresh").is_none());
    });
    // The card icon is identity-driven, not binding-driven: the node wears
    // the virtual glyph while unbound.
    let frame = canvas_frame(&view, cx);
    let card = frame
        .world
        .nodes
        .iter()
        .find(|node| node.node_id == Some(id))
        .expect("spawned card");
    assert_eq!(card.icon, Some(super::node_catalog::VIRTUAL_DEVICE_ICON));
    // Undo removes the spawn, redo restores it — with the template class
    // intact, because class entries outlive their node (ids never repeat).
    // The spawn is the only journal entry so far, so one step each way.
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(crate::service::AppRequest::UndoGraph);
        });
    });
    wait_for_graph(&view, cx, |graph| graph.node(id).is_none());
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.graph_view.source_classes.get(&id),
            Some(&super::node_catalog::SourceClass::Virtual),
            "undo keeps the class entry for the redo to restore"
        );
    });
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(crate::service::AppRequest::RedoGraph);
        });
    });
    wait_for_graph(&view, cx, |graph| graph.node(id).is_some());
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.graph_view.source_classes.get(&id),
            Some(&super::node_catalog::SourceClass::Virtual),
            "redo restores the spawn with its template class"
        );
    });
    // The undo dropped the selection with the node and the redo does not
    // bring it back — select the card again like a user would before
    // driving its inspector.
    view.update(cx, |shell, cx| {
        shell.selection.nodes.clear();
        shell.selection.nodes.insert(id);
        shell.selection.node = Some(id);
        cx.notify();
    });
    render(cx);
    // The undo/redo acks carried the service's real catalog again; re-pin
    // the deterministic one so the virtual row is there to pick.
    publish_class_catalog(&view, cx);
    cx.update(|window, cx| window.click("create-virtual-playback", cx));
    wait_for_graph(&view, cx, |graph| {
        graph
            .exports
            .iter()
            .any(|export| export.binding == Some(id))
    });
    // Clearing the binding never re-classes the node: the stored identity
    // governs, so the cleared node keeps offering the virtual rows.
    cx.update(|window, cx| window.click("unbind", cx));
    wait_for_graph(&view, cx, |graph| {
        graph.exports.len() == 1 && graph.exports[0].binding.is_none()
    });
    publish_class_catalog(&view, cx);
    cx.update(|window, _| {
        assert!(
            window.find("create-virtual-playback").visible(),
            "clearing keeps the node in the virtual class"
        );
        assert!(window.try_find("bind-input-probe-mic").is_none());
    });
    finish_service(runtime);
}

/// The physical and tone templates keep their own picker classes: a
/// physical node lists mic rows (never the VAD row or tone),
/// and a tone node offers the generator alone.
#[gpui_kit::test]
fn physical_and_tone_templates_keep_their_own_picker_classes(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    render(cx);

    let physical = spawn_source_template(&view, cx, "add-Physical input");
    publish_class_catalog(&view, cx);
    cx.update(|window, _| {
        assert!(window.find("bind-input-probe-mic").visible());
        assert!(
            window.try_find("bind-input-probe-vad").is_none(),
            "owned endpoints stay out of the physical class"
        );
        assert!(window.try_find("bind-tone").is_none());
    });

    // The tone template's follow-up BindSource edit must settle before the
    // catalog pin, or its ack republishes the real catalog over it.
    let tone = spawn_source_template(&view, cx, "add-Tone generator");
    wait_for_graph(&view, cx, |graph| {
        matches!(
            graph.node(tone).and_then(|entry| entry.source.clone()),
            Some(crate::service::InputSelection::Tone { .. })
        )
    });
    publish_class_catalog(&view, cx);
    cx.update(|window, _| {
        assert!(window.find("bind-tone").visible());
        assert!(window.find("unbind").visible());
        assert!(
            window.try_find("bind-input-probe-mic").is_none(),
            "the tone class offers the generator only"
        );
        assert!(window.try_find("bind-input-probe-vad").is_none());
    });
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.graph_view.source_classes.get(&physical),
            Some(&super::node_catalog::SourceClass::Physical)
        );
        assert_eq!(
            shell.graph_view.source_classes.get(&tone),
            Some(&super::node_catalog::SourceClass::Tone)
        );
    });
    finish_service(runtime);
}

/// The render sync materializes a class for source nodes that arrived
/// without one (the default rig, pre-split projects), and the stored class
/// then survives binding changes the picker never offered — the shape an
/// undo or an older project restore produces. The binding names where the
/// node is wired; it never re-classes it.
#[gpui_kit::test]
fn materialized_classes_survive_binding_changes_the_picker_never_offered(
    cx: &mut gpui_kit::TestAppContext,
) {
    use moiren_core::graph::NodeKind;
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    render(cx);
    let source = view.update(cx, |shell, cx| {
        let snapshot = &shell.state.read(cx).snapshot;
        let id = snapshot
            .graph
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == NodeKind::Source)
            .expect("default rig source")
            .id();
        shell.selection.node = Some(id);
        shell.chrome.inspector_open = true;
        cx.notify();
        id
    });
    settle_panels(cx);
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.graph_view.source_classes.get(&source),
            Some(&super::node_catalog::SourceClass::Tone),
            "the rig's tone-bound source materializes as a tone node"
        );
    });
    // A direct rebind to a physical endpoint — the kind of state an undo
    // step or a pre-split project carries — must not re-class the node.
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(crate::service::AppRequest::EditGraph(
                crate::service::GraphEdit::BindSource {
                    node: source,
                    source: crate::service::InputSelection::Physical {
                        endpoint_id: "legacy-mic".into(),
                    },
                },
            ));
        });
    });
    wait_for_graph(&view, cx, |graph| {
        matches!(
            graph.node(source).and_then(|entry| entry.source.clone()),
            Some(crate::service::InputSelection::Physical { endpoint_id })
                if endpoint_id == "legacy-mic"
        )
    });
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.graph_view.source_classes.get(&source),
            Some(&super::node_catalog::SourceClass::Tone),
            "a rebind never re-classes a materialized node"
        );
    });
    cx.update(|window, _| {
        assert!(
            window.find("bind-tone").visible(),
            "the tone picker outlives the rebind"
        );
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn channel_mapper_inspector_edits_a_weighted_matrix_candidate(cx: &mut gpui_kit::TestAppContext) {
    use moiren_core::graph::NodeKind;

    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));

    cx.update(|window, cx| {
        view.update(cx, |shell, cx| {
            shell
                .graph_view
                .node_search
                .update(cx, |input, cx| input.set_value("channel", window, cx));
        });
    });
    render(cx);
    cx.update(|window, cx| window.click("add-Channel mapper", cx));
    let id = wait_for(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
        });
        render(cx);
        view.update(cx, |shell, cx| {
            let state = shell.state.read(cx);
            state
                .snapshot
                .graph
                .graph
                .nodes()
                .iter()
                .find(|node| node.kind() == NodeKind::ChannelMapper)
                .map(|node| node.id())
        })
    });

    cx.update(|window, _| {
        assert!(window.find("channel-map-edit-matrix").visible());
    });
    cx.update(|window, cx| window.click("channel-map-edit-matrix", cx));
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(id)
            .and_then(|node| node.builtin.channel_mapper())
            .is_some_and(|settings| settings.matrix == vec![vec![1.0, 0.0], vec![0.0, 1.0]])
    });
    cx.update(|window, _| {
        assert!(
            window
                .try_find("channel-map-matrix-out-0-in-1-up")
                .is_some()
        );
    });
    cx.update(|window, cx| window.click("channel-map-matrix-out-0-in-1-up", cx));
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(id)
            .and_then(|node| node.builtin.channel_mapper())
            .is_some_and(|settings| settings.matrix[0][1] == 0.25)
    });
    view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph;
        assert_eq!(graph.active_revision, None);
        assert_eq!(
            graph
                .node(id)
                .unwrap()
                .builtin
                .channel_mapper()
                .unwrap()
                .matrix[0][1],
            0.25
        );
    });

    finish_service(runtime);
}

#[gpui_kit::test]
fn graph_inspector_reports_observation_without_candidate_boundary_copy(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    view.update(cx, |shell, cx| {
        let id = shell.state.read(cx).snapshot.graph.graph.nodes()[1].id();
        shell.selection.node = Some(id);
        cx.notify();
    });
    render(cx);
    cx.update(|window, _| {
        assert!(window.find("node-observation-status").visible());
        // Observation copy no longer narrates internal candidate/active state.
        assert!(window.try_find("node-observation-candidate").is_none());
    });

    finish_service(runtime);
}

#[gpui_kit::test]
fn selected_graph_inspector_node_keeps_its_level_topic_demanded(cx: &mut gpui_kit::TestAppContext) {
    let runtime = spawn_service();
    let handle = runtime.handle();
    let mut snapshot = (*initial_projection(&handle)).clone();
    let node = snapshot.graph.graph.nodes()[1].id();
    snapshot.phase = crate::service::SessionPhase::Running;
    Arc::make_mut(&mut snapshot.graph).active_revision = Some(snapshot.graph.candidate_revision);
    snapshot
        .signal_topics
        .node_levels
        .insert(node, snapshot.signal_topics.tone_output.clone());
    let topic = snapshot.signal_topics.node_levels[&node].clone();
    let state = cx.new(|_| UiState::new(handle.clone(), Arc::new(snapshot)));
    let (view, cx) = shell_with_state(cx, state);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    view.update(cx, |shell, cx| {
        shell.selection.node = Some(node);
        shell.metering.node_meter_points.borrow_mut().clear();
        // Frame-driven pumping may already have created the subscription
        // for the canvas-visible node, so the change flag is not stable
        // here; the selected node must end up demanded either way.
        shell.update_node_meters(true, cx);
        assert_eq!(
            shell.state.read(cx).node_meters.status(node),
            crate::ui::monitoring::MeterStatus::NoPublisher,
            "selected node keeps its subscription polled"
        );
        cx.notify();
    });
    wait_until(Duration::from_secs(2), || topic.business_subscribers() != 0);
    view.update(cx, |shell, cx| {
        shell.selection.node = None;
        shell.metering.node_meter_points.borrow_mut().clear();
        shell.update_node_meters(true, cx);
        assert!(shell.state.read(cx).node_meters.levels(node).is_none());
    });
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| state.poll());
    });
    // The subscription survives a short invisibility gap (viewport flaps must
    // not reset the RT window), then demand releases; drive pumps while
    // waiting because the closure sees no display frames.
    wait_until(Duration::from_secs(2), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell.update_node_meters(true, cx);
        });
        topic.business_subscribers() == 0
    });

    finish_service(runtime);
}

#[gpui_kit::test]
fn selected_node_level_demand_follows_the_inspector_meter_surface(
    cx: &mut gpui_kit::TestAppContext,
) {
    use std::sync::atomic::Ordering;

    use crate::service::{
        AppRequest, InputSelection, ManagedDriver, ServiceRuntime, SessionPhase, SessionSpec,
        test_backend::FakeBackend,
    };
    // A real running session keeps every published snapshot in the Running
    // phase, so the demand can be exercised in every direction (a crafted
    // snapshot is replaced by the live idle service on the first poll).
    let backend = FakeBackend::default();
    backend.0.timed_meter_frames.store(96, Ordering::Relaxed);
    let runtime = ServiceRuntime::spawn_with_driver(ManagedDriver::new(move |_| {
        Ok(Box::new(backend.clone()))
    }))
    .unwrap();
    let handle = runtime.handle();
    handle
        .try_request(AppRequest::Start(SessionSpec {
            source: InputSelection::Physical {
                endpoint_id: "input".into(),
            },
            output_endpoint_id: "output".into(),
            gain: 1.,
            pan: 0.,
            max_block_frames: 256,
        }))
        .unwrap();
    let snapshot = wait_for(Duration::from_secs(3), || {
        handle
            .try_snapshot()
            .filter(|snapshot| snapshot.phase == SessionPhase::Running)
    });
    let node = snapshot.graph.graph.nodes()[0].id();
    let topic = snapshot.signal_topics.node_levels[&node].clone();
    let state = cx.new(|_| UiState::new(handle, snapshot));
    let (view, cx) = shell_with_state(cx, state);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    // On the Graph page the inspector renders the selected node's meter:
    // the selection demands its level topic.
    view.update(cx, |shell, cx| {
        shell.selection.node = Some(node);
        shell.chrome.inspector_open = true;
        shell.presentation.workspace = pages::WorkspaceView::Page(pages::Page::Graph);
        shell.metering.node_meter_points.borrow_mut().clear();
        shell.update_node_meters(true, cx);
    });
    wait_until(Duration::from_secs(3), || topic.business_subscribers() != 0);
    // The Matrix page's inspector paints routes, not node meters: with the
    // pump gate still open and the node still selected, the demand must
    // release there instead of riding the selection forever (SD-9).
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = pages::WorkspaceView::Page(pages::Page::Matrix);
        shell.metering.node_meter_points.borrow_mut().clear();
        shell.update_node_meters(true, cx);
    });
    // Drive open-gate pumps while waiting: the grace must expire because no
    // surface on this page re-inserts the node, selection included.
    wait_until(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell.update_node_meters(true, cx);
        });
        topic.business_subscribers() == 0
    });
    // Back on the Graph page the meter surface returns and takes the
    // selection's demand with it.
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = pages::WorkspaceView::Page(pages::Page::Graph);
        shell.metering.node_meter_points.borrow_mut().clear();
        shell.update_node_meters(true, cx);
    });
    wait_until(Duration::from_secs(3), || topic.business_subscribers() != 0);

    finish_service(runtime);
}

/// Issue #118: the inspector's runtime-observation readout renders from
/// `node_meters`, which the metering pump updates without notifying the
/// shell — unkeyed, the cached panel froze the texts it was built with.
/// The pump now samples the readout into `InspectorKey` (status transitions
/// immediately, Peak/RMS texts on a cadence), so the panel must follow the
/// stream's status through a stall and recovery while the selection holds.
#[gpui_kit::test]
fn inspector_observation_readout_follows_meter_status_changes(cx: &mut gpui_kit::TestAppContext) {
    use std::sync::atomic::Ordering;

    use crate::service::{
        AppRequest, InputSelection, ManagedDriver, ServiceRuntime, SessionPhase, SessionSpec,
        test_backend::FakeBackend,
    };
    use crate::ui::monitoring::{MeterStatus, observation::observation_snapshot};

    // A real running session publishes real level windows; the constant
    // source converges on stable texts, so the readout's wake path is the
    // status transitions alone (stall, then recovery).
    let backend = FakeBackend::default();
    backend.0.timed_meter_frames.store(96, Ordering::Relaxed);
    let backend_state = backend.0.clone();
    let runtime = ServiceRuntime::spawn_with_driver(ManagedDriver::new(move |_| {
        Ok(Box::new(backend.clone()))
    }))
    .unwrap();
    let handle = runtime.handle();
    handle
        .try_request(AppRequest::Start(SessionSpec {
            source: InputSelection::Physical {
                endpoint_id: "input".into(),
            },
            output_endpoint_id: "output".into(),
            gain: 1.,
            pan: 0.,
            max_block_frames: 256,
        }))
        .unwrap();
    let snapshot = wait_for(Duration::from_secs(3), || {
        handle
            .try_snapshot()
            .filter(|snapshot| snapshot.phase == SessionPhase::Running)
    });
    let node = snapshot.graph.graph.nodes()[0].id();
    let state = cx.new(|_| UiState::new(handle, snapshot));
    let (view, cx) = shell_with_state(cx, state);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    view.update(cx, |shell, cx| {
        shell.selection.node = Some(node);
        shell.chrome.inspector_open = true;
        shell.set_page(pages::Page::Graph, cx);
        shell.metering.node_meter_points.borrow_mut().clear();
        cx.notify();
    });
    render(cx);
    // The first sample is immediate: once levels land, the snapshot rides
    // the key and matches what a fresh build from the live table says.
    wait_until(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell.update_node_meters(true, cx);
            let live = observation_snapshot(&shell.state.read(cx).node_meters, node);
            !live.texts.is_empty() && shell.inspector.read(cx).observation.as_ref() == Some(&live)
        })
    });
    view.update(cx, |shell, cx| {
        assert_eq!(
            shell.inspector.read(cx).observation.as_ref().map(|s| &s.status),
            Some(&MeterStatus::Live)
        );
    });
    // The sampled snapshot rode the key and notified: fresh frames must
    // rebuild the panel with the levels the live table now holds (the first
    // build predates any window; the cached splice applies a re-keyed panel
    // on the following frame, so settle before asserting).
    settle_panels(cx);
    cx.update(|window, _| {
        assert!(window.find("node-observation-levels").visible());
    });

    // A delivery stall is a status change: it must re-key the panel at once
    // (not on the text cadence) — the stored status follows the live one.
    // (The texts keep decaying through the stall, so only the status is
    // compared here; the stored==live glue is pinned above on the constant
    // source.)
    backend_state.pause_audio.store(true, Ordering::Relaxed);
    wait_until(Duration::from_secs(10), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell.update_node_meters(true, cx);
            shell
                .inspector
                .read(cx)
                .observation
                .as_ref()
                .is_some_and(|sampled| sampled.status == MeterStatus::Stale)
        })
    });
    // Recovery is a status change too, and the texts come back with it.
    backend_state.pause_audio.store(false, Ordering::Relaxed);
    wait_until(Duration::from_secs(5), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell.update_node_meters(true, cx);
            shell.inspector.read(cx).observation.as_ref().is_some_and(|sampled| {
                sampled.status == MeterStatus::Live && !sampled.texts.is_empty()
            })
        })
    });

    finish_service(runtime);
}

#[gpui_kit::test]
fn node_library_native_drop_uses_camera_world_position_and_opens_only_node_properties(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    view.update(cx, |shell, cx| {
        shell.graph_view.camera = Camera {
            pan_x: 60.,
            pan_y: 35.,
            zoom: 0.89,
            adjusted: true,
        };
        cx.notify();
    });
    let frame = canvas_frame(&view, cx);
    let origin = cx.update(|window, _| {
        let bounds = window.find("library-Gain").bounds();
        bounds.origin + point(px(8.), px(12.))
    });
    let target = frame.bounds.origin + point(px(320.), px(240.));
    let expected = frame.camera.canvas_to_world((320., 240.));
    cx.simulate_mouse_down(origin, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(
        origin + point(px(15.), px(0.)),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    render(cx);
    cx.simulate_mouse_move(target, Some(MouseButton::Left), Modifiers::default());
    render(cx);
    cx.simulate_mouse_up(target, MouseButton::Left, Modifiers::default());
    wait_until(Duration::from_secs(2), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
        });
        render(cx);
        view.update(cx, |shell, cx| {
            shell.state.read(cx).snapshot.graph.nodes.len() == 5
                && shell.graph_view.pending_node_spawn.is_none()
        })
    });
    view.update(cx, |shell, cx| {
        let key = shell.selection.node.expect("created node is selected");
        let position = shell.graph_view.node_positions[&key];
        assert_close(position.0, expected.0);
        assert_close(position.1, expected.1);
        assert!(shell.selection.route.is_none());
        assert_eq!(shell.state.read(cx).snapshot.graph.active_revision, None);
    });
    cx.update(|window, _| {
        assert!(window.find("node-name-display").visible());
        assert!(window.try_find("disconnect-route").is_none());
    });
    finish_service(runtime);
}

/// The rubber band is frame-driven: the canvas prepaint paints it and
/// applies its hits once per frame. With every meter at rest and no session
/// running, the meter demand is idle — the gesture itself must arm the
/// frame loop, or box select freezes until the next elapsed-time publish.
/// With signal playing, starting a box select must not degrade the card
/// meters to the elapsed-publication cadence: the drag arms frames, and the
/// hot layer keeps pumping the ballistics every frame while the gesture
/// holds.
#[gpui_kit::test]
fn graph_box_select_keeps_the_meters_pumping_during_the_drag(cx: &mut gpui_kit::TestAppContext) {
    use crate::service::{
        AppRequest, InputSelection, ManagedDriver, ServiceRuntime, SessionPhase, SessionSpec,
    };
    use std::sync::atomic::Ordering;
    let backend = crate::service::test_backend::FakeBackend::default();
    backend.0.timed_meter_frames.store(96, Ordering::Relaxed);
    let runtime = ServiceRuntime::spawn_with_driver(ManagedDriver::new(move |_| {
        Ok(Box::new(backend.clone()))
    }))
    .unwrap();
    let handle = runtime.handle();
    handle
        .try_request(AppRequest::Start(SessionSpec {
            source: InputSelection::Physical {
                endpoint_id: "input".into(),
            },
            output_endpoint_id: "output".into(),
            gain: 1.,
            pan: 0.,
            max_block_frames: 256,
        }))
        .unwrap();
    let snapshot = wait_for(Duration::from_secs(3), || {
        handle
            .try_snapshot()
            .filter(|snapshot| snapshot.phase == SessionPhase::Running)
    });
    let node = snapshot.graph.graph.nodes()[0].id();
    cx.update(gpui_kit::init);
    let state = cx.new(|_| crate::ui::state::UiState::new(handle, snapshot));
    let (view, cx) = crate::ui::shell::test_harness::shell_with_state(cx, state);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        shell.chrome.compact = false;
        cx.notify();
    });
    render(cx);
    crate::ui::shell::test_harness::settle_panels(cx);
    let frame = canvas_frame(&view, cx);
    let center = node_position(&frame, 0);
    // Signal is flowing: the loop runs on meter motion alone.
    wait_until(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
        });
        render(cx);
        view.read_with(cx, |shell, cx| {
            shell.state.read(cx).node_meters.raw_levels(node).is_some()
        })
    });
    // Start the box select away from the card and hold it: the hot layer's
    // pump must keep advancing every frame while the gesture holds — the
    // pump is what updates the card meters' readings.
    let anchor = center + point(px(300.), px(200.));
    cx.simulate_mouse_down(anchor, MouseButton::Left, Modifiers::default());
    let cadence = |view: &Entity<StudioShell>, cx: &mut VisualTestContext| {
        view.read_with(cx, |shell, _| {
            let trace = shell.trace.borrow();
            (trace.graph_frames, trace.graph_meter_paints)
        })
    };
    let mut painted_rounds = 0;
    let mut previous = cadence(&view, cx);
    for step in 0..6 {
        cx.simulate_mouse_move(
            anchor + point(px(10. * (step as f32) + 10.), px(0.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
        });
        let (frames, paints) = cadence(&view, cx);
        if paints > previous.1 {
            painted_rounds += 1;
        }
        assert!(
            frames > previous.0,
            "the meter pump stalled during the box select (frame {step})"
        );
        previous = (frames, paints);
    }
    view.read_with(cx, |shell, _| {
        assert!(
            shell.graph_gestures.selection_drag.is_some(),
            "the gesture must be held"
        );
    });
    assert!(
        painted_rounds >= 5,
        "the card meters stopped painting during the box select: {painted_rounds}/6 rounds painted"
    );
    // A stale platform visibility flag (fully occluded, then a fast alt-tab)
    // must not blank the meter updates mid-gesture: the drag proves the
    // window is interactive.
    view.update(cx, |shell, cx| {
        shell.presentation.visible = false;
        cx.notify();
    });
    let mut previous = cadence(&view, cx).0;
    let mut pumped_while_hidden = 0;
    for step in 0..4 {
        cx.simulate_mouse_move(
            anchor + point(px(80. + 10. * (step as f32)), px(0.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
        });
        let frames = cadence(&view, cx).0;
        if frames > previous {
            pumped_while_hidden += 1;
        }
        previous = frames;
    }
    view.read_with(cx, |shell, cx| {
        assert!(
            shell.graph_gestures.selection_drag.is_some(),
            "the gesture must still hold"
        );
        assert!(
            shell.state.read(cx).node_meters.status(node)
                != crate::ui::monitoring::MeterStatus::Hidden,
            "the node meters must not drop their subscriptions mid-gesture"
        );
    });
    assert!(
        pumped_while_hidden >= 3,
        "the pump stalled while the visibility flag was stale: {pumped_while_hidden}/4 rounds"
    );
    cx.simulate_mouse_up(
        anchor + point(px(120.), px(0.)),
        MouseButton::Left,
        Modifiers::default(),
    );
    finish_service(runtime);
}

#[gpui_kit::test]
fn graph_box_select_runs_frames_and_applies_hits_while_everything_rests(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        shell.chrome.compact = false;
        cx.notify();
    });
    render(cx);
    // The sidebar/inspector close springs animate; let them finish before
    // measuring the at-rest frame loop.
    crate::ui::shell::test_harness::settle_panels(cx);
    let frame = canvas_frame(&view, cx);
    let node = frame.world.nodes[0].node_id.expect("projected node id");
    let center = node_position(&frame, 0);
    // At rest: no session, meters parked — the loop must be standing down
    // (any spring tail from the initial layout dies within a few frames).
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| state.poll());
    });
    let mut rest_frames = 0;
    for _ in 0..6 {
        cx.update(|window, cx| {
            rest_frames = window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
    }
    cx.update(|window, cx| assert_eq!(window.simulate_next_frame(cx), 0));
    // Background press: the gesture arms the loop immediately.
    let anchor = center - point(px(120.), px(60.));
    cx.simulate_mouse_down(anchor, MouseButton::Left, Modifiers::default());
    cx.update(|window, cx| {
        assert!(
            window.simulate_next_frame(cx) > 0,
            "the box-select gesture must arm the frame loop"
        );
        window.draw(cx).clear(cx);
    });
    // Drag the band across the node: the prepaint applies the hits.
    let finish = center + point(px(120.), px(60.));
    cx.simulate_mouse_move(
        anchor + point(px(60.), px(30.)),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    cx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
    });
    cx.simulate_mouse_move(finish, Some(MouseButton::Left), Modifiers::default());
    cx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
    });
    view.update(cx, |shell, _| {
        assert!(
            shell.selection.nodes.contains(&node),
            "the band crossing the node must select it"
        );
    });
    // The selection highlight is cached-canvas content: every selection
    // change must rebuild the page within the gesture's frames — the tint
    // may not wait for the next publish.
    let renders = view.read_with(cx, |shell, _| shell.trace.borrow().graph_renders);
    // Shrink the band back to the anchor: the node leaves the selection.
    // The rebuild rides two effect passes (shell notify -> host notify ->
    // render), so give the cycle two frames.
    cx.simulate_mouse_move(
        anchor + point(px(8.), px(8.)),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    for _ in 0..2 {
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
    }
    view.read_with(cx, |shell, _| {
        assert!(
            shell.selection.nodes.is_empty(),
            "the shrunken band must deselect"
        );
        assert!(
            shell.trace.borrow().graph_renders > renders,
            "a selection change must rebuild the cached page immediately"
        );
    });
    // Release: the loop stands down again.
    cx.simulate_mouse_up(finish, MouseButton::Left, Modifiers::default());
    view.update(cx, |shell, _| {
        assert!(shell.graph_gestures.selection_drag.is_none())
    });
    for _ in 0..6 {
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
    }
    cx.update(|window, cx| {
        assert_eq!(
            window.simulate_next_frame(cx),
            0,
            "the frame loop must stand down when the gesture ends"
        );
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn set_page_cancels_canvas_gestures_and_restores_the_poll_pump(cx: &mut gpui_kit::TestAppContext) {
    use crate::service::{
        AppRequest, InputSelection, ManagedDriver, ServiceRuntime, SessionPhase, SessionSpec,
    };
    use std::sync::atomic::Ordering;
    let backend = crate::service::test_backend::FakeBackend::default();
    backend.0.timed_meter_frames.store(96, Ordering::Relaxed);
    let runtime = ServiceRuntime::spawn_with_driver(ManagedDriver::new(move |_| {
        Ok(Box::new(backend.clone()))
    }))
    .unwrap();
    let handle = runtime.handle();
    handle
        .try_request(AppRequest::Start(SessionSpec {
            source: InputSelection::Physical {
                endpoint_id: "input".into(),
            },
            output_endpoint_id: "output".into(),
            gain: 1.,
            pan: 0.,
            max_block_frames: 256,
        }))
        .unwrap();
    let snapshot = wait_for(Duration::from_secs(3), || {
        handle
            .try_snapshot()
            .filter(|snapshot| snapshot.phase == SessionPhase::Running)
    });
    cx.update(gpui_kit::init);
    let state = cx.new(|_| crate::ui::state::UiState::new(handle, snapshot));
    let (view, cx) = crate::ui::shell::test_harness::shell_with_state(cx, state);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        shell.chrome.compact = false;
        cx.notify();
    });
    render(cx);
    crate::ui::shell::test_harness::settle_panels(cx);
    let frame = canvas_frame(&view, cx);
    let node = frame.world.nodes[0].node_id.expect("projected node id");
    let center = node_position(&frame, 0);
    wait_until(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
        });
        render(cx);
        view.read_with(cx, |shell, cx| {
            shell.state.read(cx).node_meters.raw_levels(node).is_some()
        })
    });
    // Middle-button press on the canvas background: a pan grab in flight.
    let anchor = center + point(px(300.), px(200.));
    cx.simulate_mouse_down(anchor, MouseButton::Middle, Modifiers::default());
    view.read_with(cx, |shell, cx| {
        assert!(
            shell.graph_gestures.pan_grab.is_some(),
            "the middle press must arm a pan grab"
        );
        assert!(shell.drag_active());
        assert!(
            shell.frames_wanted(cx),
            "the in-flight gesture must keep taking frames on the canvas page"
        );
    });
    // Switch pages while the middle button stays held (the real trigger: a
    // left click on a workspace tab during a pan). The grab can never see
    // its mouse-up on the new page, so the switch must cancel it.
    view.update(cx, |shell, cx| shell.set_page(pages::Page::Matrix, cx));
    view.read_with(cx, |shell, cx| {
        assert!(
            shell.graph_gestures.pan_grab.is_none(),
            "the pan grab must not survive the page switch"
        );
        assert!(shell.graph_gestures.selection_drag.is_none());
        assert!(shell.graph_gestures.node_drag.is_none());
        assert!(shell.graph_gestures.connection_drag.is_none());
        assert!(shell.graph_gestures.background_click.is_none());
        assert!(!shell.drag_active());
        assert!(
            !shell.frames_wanted(cx),
            "the DRAG demand must be cleared along with the gesture"
        );
    });
    // Defense in depth: a grab that dodged every lifecycle hook must not
    // starve the control-side poll, the only meter pump the Matrix page has.
    view.update(cx, |shell, _| {
        shell.graph_gestures.pan_grab = Some((100., 100.))
    });
    view.read_with(cx, |shell, cx| {
        assert!(shell.drag_active());
        assert!(
            !shell.frames_wanted(cx),
            "a stale grab off the canvas page must not gate the poll pump"
        );
    });
    // The desktop poll skips its meter pump exactly while frames are wanted;
    // once the stale grab stops counting, one poll must advance the meters.
    wait_until(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            !shell.frames_wanted(cx) && shell.pump_meters(cx)
        })
    });
    // Back on the Graph page the leftover grab is cancelled by the same
    // path, and no rubber band state can resurface with it.
    view.update(cx, |shell, cx| shell.set_page(pages::Page::Graph, cx));
    view.read_with(cx, |shell, _| {
        assert!(shell.graph_gestures.pan_grab.is_none());
        assert!(
            shell.graph_gestures.selection_drag.is_none(),
            "no rubber band may survive the round trip"
        );
    });
    render(cx);
    finish_service(runtime);
}

#[gpui_kit::test]
fn window_deactivation_cancels_canvas_gestures(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        shell.chrome.compact = false;
        cx.notify();
    });
    render(cx);
    let frame = canvas_frame(&view, cx);
    let anchor = node_position(&frame, 0) - point(px(120.), px(60.));
    cx.simulate_mouse_down(anchor, MouseButton::Middle, Modifiers::default());
    view.read_with(cx, |shell, _| {
        assert!(shell.graph_gestures.pan_grab.is_some())
    });
    // The test platform only tracks a foreground window after an explicit
    // activation; make this window active before blurring it.
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    // Alt+Tab mid-pan: the mouse-up lands in the other window and the grab
    // would stay armed forever; deactivation must cancel it instead.
    cx.deactivate_window();
    view.read_with(cx, |shell, _| {
        assert!(
            shell.graph_gestures.pan_grab.is_none() && !shell.drag_active(),
            "deactivation must cancel the in-flight pan grab"
        );
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn graph_fractional_zoom_drag_hand_pan_and_fit_share_rendered_geometry(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        shell.chrome.compact = false;
        shell.graph_view.camera = Camera {
            pan_x: 120.,
            pan_y: 90.,
            zoom: 0.89,
            adjusted: true,
        };
        cx.notify();
    });
    // Closing the library opens the rail spring; canvas geometry must be
    // measured against settled panel widths.
    settle_panels(cx);
    let frame = canvas_frame(&view, cx);
    let id = frame.world.nodes[0].node_id.expect("projected node id");
    let start = node_position(&frame, 0);
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    // Keep this free-drag check away from the other cards' resized edges.
    let finish = start + point(px(89.), px(-108. * frame.camera.zoom));
    cx.simulate_mouse_move(finish, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(finish, MouseButton::Left, Modifiers::default());
    let dragged = canvas_frame(&view, cx);
    assert_close(dragged.world.nodes[0].x, frame.world.nodes[0].x + 100.);
    assert_close(dragged.world.nodes[0].y, frame.world.nodes[0].y - 108.);
    assert_close(
        dragged.wires[0].points[0].0,
        frame.wires[0].points[0].0 + 89.,
    );
    view.update(cx, |shell, _| {
        assert_eq!(shell.selection.node, Some(id));
        assert!(shell.graph_gestures.node_drag.is_none());
        assert_eq!(shell.graph_view.camera, frame.camera);
    });
    cx.update(|window, cx| window.click("tool-hand", cx));
    let start = node_position(&dragged, 0);
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    let finish = start + point(px(-42.), px(25.));
    cx.simulate_mouse_move(finish, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(finish, MouseButton::Left, Modifiers::default());
    let panned = canvas_frame(&view, cx);
    assert_close(panned.camera.pan_x, frame.camera.pan_x - 42.);
    assert_close(panned.camera.pan_y, frame.camera.pan_y + 25.);
    assert_close(panned.world.nodes[0].x, dragged.world.nodes[0].x);
    let background = panned.bounds.origin + point(px(900.), px(420.));
    cx.simulate_mouse_down(background, MouseButton::Middle, Modifiers::default());
    let finish = background + point(px(18.), px(-12.));
    cx.simulate_mouse_move(finish, MouseButton::Middle, Modifiers::default());
    cx.simulate_mouse_up(finish, MouseButton::Middle, Modifiers::default());
    let middle_panned = canvas_frame(&view, cx);
    assert_close(middle_panned.camera.pan_x, panned.camera.pan_x + 18.);
    assert_close(middle_panned.camera.pan_y, panned.camera.pan_y - 12.);
    view.update(cx, |shell, _| {
        assert!(shell.graph_gestures.pan_grab.is_none())
    });
    cx.update(|window, cx| {
        window.click("tool-select", cx);
        window.click("zoom-fit", cx);
    });
    let fitted = canvas_frame(&view, cx);
    for layout in &fitted.nodes {
        assert!(fitted.viewport().contains(&layout.card.origin));
        assert!(fitted.viewport().contains(
            &(layout.card.origin + point(layout.card.size.width, layout.card.size.height))
        ));
    }
    let start = node_position(&fitted, 0);
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    view.update(cx, |shell, _| assert_eq!(shell.selection.node, Some(id)));
    cx.simulate_mouse_up(start, MouseButton::Left, Modifiers::default());
    finish_service(runtime);
}

#[gpui_kit::test]
fn graph_rubber_band_selects_then_delete_removes_the_whole_selection(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    view.update(cx, |shell, cx| {
        let nodes = shell
            .state
            .read(cx)
            .snapshot
            .graph
            .graph
            .topological_order()
            .unwrap();
        for (index, id) in nodes.iter().enumerate() {
            shell
                .graph_view
                .node_positions
                .insert(*id, (80. + index as f32 * 230., 60.));
        }
        shell.graph_view.camera = Camera {
            pan_x: 0.,
            pan_y: 0.,
            zoom: 1.,
            adjusted: true,
        };
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    settle_panels(cx);
    let frame = canvas_frame(&view, cx);
    // Band from empty background over the first two node cards only.
    let start = frame.bounds.origin + point(px(20.), px(10.));
    let end = frame.bounds.origin + point(px(500.), px(170.));
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::default());
    // The band selection is applied from the canvas prepaint each frame.
    render(cx);
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| state.poll());
        assert_eq!(shell.selection.nodes.len(), 2, "band covers two nodes");
        assert!(shell.selection.node.is_none(), "no primary from a band");
    });
    render(cx);
    cx.simulate_keystrokes("delete");
    wait_for_graph(&view, cx, |graph| graph.nodes.len() == 2);
    view.update(cx, |shell, _| {
        assert!(shell.selection.nodes.is_empty());
        assert!(shell.selection.node.is_none());
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn graph_curved_wire_click_after_fit_selects_real_edge_without_changing_topology(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        let nodes = shell
            .state
            .read(cx)
            .snapshot
            .graph
            .graph
            .topological_order()
            .unwrap();
        for (index, id) in nodes.iter().enumerate() {
            shell.graph_view.node_positions.insert(
                *id,
                (
                    80. + index as f32 * 230.,
                    if index % 2 == 0 { 50. } else { 520. },
                ),
            );
        }
        shell.graph_view.camera.adjusted = false;
        cx.notify();
    });
    settle_panels(cx);
    let fitted = canvas_frame(&view, cx);
    let position = wire_position(&fitted, 0);
    // First click selects; the second opens the inspector.
    cx.simulate_click(position, Modifiers::default());
    cx.simulate_click(position, Modifiers::default());
    view.update(cx, |shell, cx| {
        let state = shell.state.read(cx);
        let edge = &state.snapshot.graph.graph.edges()[0];
        assert_eq!(
            shell.selection.route,
            Some((edge.src_port(), edge.dst_port()))
        );
        assert!(shell.selection.node.is_none());
        assert_eq!(state.snapshot.graph.graph.edges().len(), 3);
    });
    cx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.find("matrix-inspector").visible());
        assert!(window.find("disconnect-route").visible());
    });
    // The freshly opened panel is still springing open; let it settle before
    // clicking controls inside it.
    settle_panels(cx);
    let dial = cx.update(|window, _| window.find("route-gain-dial").bounds().center());
    cx.simulate_mouse_move(dial, None, Modifiers::default());
    cx.simulate_event(ScrollWheelEvent {
        position: dial,
        delta: ScrollDelta::Lines(point(0., 1.)),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
    });
    wait_for_graph(&view, cx, |graph| graph.graph.edges()[0].params().gain > 1.);
    view.update(cx, |shell, cx| {
        assert_eq!(shell.state.read(cx).snapshot.graph.graph.edges().len(), 3);
        assert!(shell.selection.route.is_some());
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn graph_panning_preserves_node_or_wire_selection_and_inspector_visibility(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    for wire_selected in [false, true] {
        for inspector_open in [false, true] {
            for mode in 0..4 {
                let selection = view.update(cx, |shell, cx| {
                    let graph = &shell.state.read(cx).snapshot.graph.graph;
                    let node = graph.nodes()[1].id();
                    let edge = &graph.edges()[0];
                    let route = (edge.src_port(), edge.dst_port());
                    shell.selection.node = (!wire_selected).then_some(node);
                    shell.selection.nodes = shell.selection.node.into_iter().collect();
                    shell.selection.route = wire_selected.then_some(route);
                    shell.chrome.inspector_open = inspector_open;
                    shell.chrome.sidebar_open = false;
                    shell.graph_gestures.hand_tool = mode >= 2;
                    shell.graph_view.camera = Camera {
                        pan_x: 60.,
                        pan_y: 80.,
                        zoom: 0.75,
                        adjusted: true,
                    };
                    cx.notify();
                    (shell.selection.node, shell.selection.route)
                });
                let frame = canvas_frame(&view, cx);
                let start = match mode {
                    2 => node_position(&frame, 0),
                    3 => wire_position(&frame, 0),
                    _ => frame.bounds.origin + point(px(180.), frame.bounds.size.height - px(80.)),
                };
                let button = match mode {
                    // Background panning is right-button (Windows style);
                    // middle always pans; the hand tool pans with the left.
                    0 => MouseButton::Right,
                    1 => MouseButton::Middle,
                    _ => MouseButton::Left,
                };
                cx.simulate_mouse_down(start, button, Modifiers::default());
                view.update(cx, |shell, _| {
                    assert_eq!((shell.selection.node, shell.selection.route), selection);
                    assert_eq!(shell.chrome.inspector_open, inspector_open);
                });
                let end = start + point(px(28.), px(18.));
                cx.simulate_mouse_move(end, Some(button), Modifiers::default());
                cx.simulate_mouse_up(end, button, Modifiers::default());
                view.update(cx, |shell, _| {
                    assert_eq!((shell.selection.node, shell.selection.route), selection);
                    assert_eq!(shell.chrome.inspector_open, inspector_open);
                    assert_close(shell.graph_view.camera.pan_x, 88.);
                    assert_close(shell.graph_view.camera.pan_y, 98.);
                    assert!(shell.graph_gestures.pan_grab.is_none());
                });
            }
        }
    }
    finish_service(runtime);
}

#[gpui_kit::test]
fn graph_scroll_pinch_and_toolbar_zoom_preserve_their_canvas_anchors(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime) = test_shell(cx);
    view.update(cx, |shell, cx| {
        shell.graph_view.camera = Camera {
            pan_x: 100.,
            pan_y: 80.,
            zoom: 0.89,
            adjusted: true,
        };
        cx.notify();
    });
    let before = canvas_frame(&view, cx);
    // Empty canvas: the default rig's tone and gain dials now consume
    // wheel events over themselves (design 18 B3).
    let local = (600., 600.);
    let position = before.bounds.origin + point(px(local.0), px(local.1));
    cx.simulate_mouse_move(position, None, Modifiers::default());
    cx.simulate_event(ScrollWheelEvent {
        position,
        delta: ScrollDelta::Lines(point(0., 1.)),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
    });
    let wheel = canvas_frame(&view, cx);
    let anchor = before.camera.canvas_to_world(local);
    assert_close(wheel.camera.zoom, 0.89 * 1.02);
    assert_close(wheel.camera.world_to_canvas(anchor).0, local.0);
    assert_close(wheel.camera.world_to_canvas(anchor).1, local.1);
    cx.simulate_event(PinchEvent {
        position,
        delta: 0.1,
        modifiers: Modifiers::default(),
        phase: TouchPhase::Moved,
    });
    let pinched = canvas_frame(&view, cx);
    assert_close(pinched.camera.zoom, wheel.camera.zoom * 1.1);
    assert_close(pinched.camera.world_to_canvas(anchor).0, local.0);
    assert_close(pinched.camera.world_to_canvas(anchor).1, local.1);
    cx.simulate_event(ScrollWheelEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(13.), px(-9.))),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
    });
    let panned = canvas_frame(&view, cx);
    assert_close(panned.camera.pan_x, pinched.camera.pan_x + 13.);
    assert_close(panned.camera.pan_y, pinched.camera.pan_y - 9.);
    cx.simulate_event(ScrollWheelEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(0.), px(60.))),
        modifiers: Modifiers {
            control: true,
            ..Modifiers::default()
        },
        touch_phase: TouchPhase::Moved,
    });
    let control_zoomed = canvas_frame(&view, cx);
    assert_close(control_zoomed.camera.zoom, panned.camera.zoom * 1.02);
    let control_anchor = panned.camera.canvas_to_world(local);
    assert_close(
        control_zoomed.camera.world_to_canvas(control_anchor).0,
        local.0,
    );
    assert_close(
        control_zoomed.camera.world_to_canvas(control_anchor).1,
        local.1,
    );
    let center = (
        control_zoomed.viewport().size.width / 2.,
        control_zoomed.viewport().size.height / 2.,
    );
    let center_world = control_zoomed.camera.canvas_to_world(center);
    cx.update(|window, cx| window.click("zoom-in", cx));
    let zoomed = canvas_frame(&view, cx);
    assert_close(zoomed.camera.world_to_canvas(center_world).0, center.0);
    assert_close(zoomed.camera.world_to_canvas(center_world).1, center.1);
    finish_service(runtime);
}

#[gpui_kit::test]
fn collapsed_library_rail_keeps_spawning_and_the_handle_stays_visible(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    let baseline = view.update(cx, |shell, cx| {
        shell.state.read(cx).snapshot.graph.nodes.len()
    });
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        // Regression: the handle used to paint under the canvas host.
        assert!(window.find("library-toggle").visible());
        // The detail panel is open, so the icon rail stays hidden.
        assert!(
            !window.find("library-rail").visible(),
            "rail must not show while the library is expanded"
        );
        window.click("library-toggle", cx);
    });
    view.update(cx, |shell, _| {
        assert!(
            !shell.chrome.sidebar_open,
            "handle collapses the detail sleeve"
        );
    });
    settle_panels(cx);
    cx.update(|window, cx| {
        window.render_frame(cx);
        // Collapsed, the rail replaces the detail panel entirely.
        assert!(window.find("library-rail").visible());
        // The rail rides the library edge with the handle beside it.
        let page = window.find("graph-page").bounds();
        let handle = window.find("library-toggle").bounds();
        assert_close(
            f32::from(handle.origin.x - page.origin.x),
            crate::ui::theme::LIBRARY_RAIL_WIDTH + 2.,
        );
        // Icons keep spawning nodes from the collapsed form.
        window.click("rail-Gain", cx);
    });
    wait_for_graph(&view, cx, |graph| graph.nodes.len() == baseline + 1);
    view.update(cx, |shell, _| {
        assert!(
            shell.selection.node.is_some(),
            "the spawned node is selected"
        );
        assert!(shell.chrome.inspector_open, "spawning opens the inspector");
    });
    finish_service(runtime);
}

/// Meter motion on the graph page must not rebuild the cached page content
/// or chrome: every drawn frame rebuilds the shell's root element, and that
/// rebuild must splice the cached graph page (projection, library, toolbar)
/// instead of re-projecting. The meter frame still pumps per frame, real
/// edits still invalidate the cache, and the loop stands down under the
/// settings overlay.
#[gpui_kit::test]
fn graph_meter_animation_does_not_rebuild_the_cached_page(cx: &mut gpui_kit::TestAppContext) {
    use crate::service::{
        AppRequest, InputSelection, ManagedDriver, ServiceRuntime, SessionPhase, SessionSpec,
    };
    use std::sync::atomic::Ordering;
    let backend = crate::service::test_backend::FakeBackend::default();
    backend.0.timed_meter_frames.store(96, Ordering::Relaxed);
    let runtime = ServiceRuntime::spawn_with_driver(ManagedDriver::new(move |_| {
        Ok(Box::new(backend.clone()))
    }))
    .unwrap();
    let handle = runtime.handle();
    handle
        .try_request(AppRequest::Start(SessionSpec {
            source: InputSelection::Physical {
                endpoint_id: "input".into(),
            },
            output_endpoint_id: "output".into(),
            gain: 1.,
            pan: 0.,
            max_block_frames: 256,
        }))
        .unwrap();
    let snapshot = wait_for(Duration::from_secs(3), || {
        handle
            .try_snapshot()
            .filter(|snapshot| snapshot.phase == SessionPhase::Running)
    });
    let node = snapshot.graph.graph.nodes()[0].id();
    cx.update(gpui_kit::init);
    let state = cx.new(|_| UiState::new(handle, snapshot));
    let (view, cx) = shell_with_state(cx, state);
    cx.simulate_resize(size(px(1440.), px(900.)));
    cx.update(|window, cx| {
        assert!(
            !window.is_a11y_active(),
            "this regression measures the accessibility-inactive cache path"
        );
        window.render_frame(cx);
    });
    // Live publications must arm the graph meter frame before steady-state
    // measurements begin.
    wait_until(Duration::from_secs(3), || {
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        view.read_with(cx, |shell, cx| {
            shell.state.read(cx).node_meters.raw_levels(node).is_some()
        })
    });
    // The panels' opening springs animate against the shell; let them settle
    // before measuring so only the meter frame can request frames.
    std::thread::sleep(Duration::from_millis(900));
    for _ in 0..3 {
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
    }
    let before = view.read_with(cx, |shell, _| {
        let trace = shell.trace.borrow();
        (trace.graph_renders, trace.graph_frames)
    });
    for _ in 0..10 {
        cx.update(|window, cx| {
            assert!(window.simulate_next_frame(cx) > 0);
            window.draw(cx).clear(cx);
        });
    }
    let after = view.read_with(cx, |shell, _| {
        assert!(
            shell.metering.node_meter_points.borrow().contains(&node),
            "graph meter demand must survive animation-only frames"
        );
        let trace = shell.trace.borrow();
        (trace.graph_renders, trace.graph_frames)
    });
    // Every drawn frame rebuilds the shell's root element (GPUI lays the
    // root out from scratch); the isolation contract is that this rebuild
    // splices the cached page content instead of re-projecting the graph.
    // The toolbar and status bar rebuild every frame by necessity: their
    // window drag regions must re-register their hitboxes per frame (the
    // splice does not replay window-control registrations).
    assert_eq!(
        after.0, before.0,
        "meter animation must not rebuild the cached graph page"
    );
    assert!(
        after.1 >= before.1 + 10,
        "the graph meter frame must actually pump per frame"
    );

    // A real state change still invalidates the cached page.
    view.update(cx, |shell, cx| {
        shell.selection.nodes.insert(node);
        shell.selection.node = Some(node);
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        view.read_with(cx, |shell, _| shell.trace.borrow().graph_renders) > after.0,
        "a selection change must still re-render the graph page"
    );

    // The settings overlay must stop the meter frame loop.
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = pages::WorkspaceView::Settings {
            resume: shell.presentation.workspace.page(),
        };
        cx.notify();
    });
    cx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
    });
    cx.update(|window, cx| {
        assert_eq!(
            window.simulate_next_frame(cx),
            0,
            "settings must stop the graph meter frame loop"
        );
    });
    finish_service(runtime);
}

/// A cached view replays last frame's paint operations on cache hits, so the
/// bars the cached canvas painted stand still there. The meter frame's
/// overlay must repaint them from live ballistics on every animation-only
/// frame: its paint counter advances with the pump, the cached page stays
/// flat, and the display ballistics keep decaying into what it paints.
#[gpui_kit::test]
fn graph_meter_frame_repaints_node_bars_across_animation_only_frames(
    cx: &mut gpui_kit::TestAppContext,
) {
    use crate::service::{
        AppRequest, InputSelection, ManagedDriver, ServiceRuntime, SessionPhase, SessionSpec,
    };
    use std::sync::atomic::Ordering;
    let backend = crate::service::test_backend::FakeBackend::default();
    backend.0.timed_meter_frames.store(96, Ordering::Relaxed);
    let backend_state = backend.0.clone();
    let runtime = ServiceRuntime::spawn_with_driver(ManagedDriver::new(move |_| {
        Ok(Box::new(backend.clone()))
    }))
    .unwrap();
    let handle = runtime.handle();
    handle
        .try_request(AppRequest::Start(SessionSpec {
            source: InputSelection::Physical {
                endpoint_id: "input".into(),
            },
            output_endpoint_id: "output".into(),
            gain: 1.,
            pan: 0.,
            max_block_frames: 256,
        }))
        .unwrap();
    let snapshot = wait_for(Duration::from_secs(3), || {
        handle
            .try_snapshot()
            .filter(|snapshot| snapshot.phase == SessionPhase::Running)
    });
    let node = snapshot.graph.graph.nodes()[0].id();
    cx.update(gpui_kit::init);
    let state = cx.new(|_| UiState::new(handle, snapshot));
    let (view, cx) = shell_with_state(cx, state);
    cx.simulate_resize(size(px(1440.), px(900.)));
    cx.update(|window, cx| window.render_frame(cx));
    wait_until(Duration::from_secs(3), || {
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        view.read_with(cx, |shell, cx| {
            let state = shell.state.read(cx);
            state.node_meters.raw_levels(node).is_some()
                && state.node_meters.channel_levels(node).is_some()
        })
    });
    // The panels' opening springs animate against the shell; let them settle
    // before measuring so only the meter frame can request frames.
    std::thread::sleep(Duration::from_millis(900));
    for _ in 0..3 {
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
    }
    // Stop the source so the measured hold is the delivery-gap semantics,
    // not fresh publications resetting the bar upward.
    backend_state.pause_audio.store(true, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(20));
    cx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
    });
    let (bar_before, paints_before, renders_before) = view.read_with(cx, |shell, cx| {
        let state = shell.state.read(cx);
        let trace = shell.trace.borrow();
        (
            state.node_meters.channel_levels(node).unwrap()[0].bar,
            trace.graph_meter_paints,
            trace.graph_renders,
        )
    });
    std::thread::sleep(Duration::from_millis(30));
    for _ in 0..10 {
        cx.update(|window, cx| {
            assert!(window.simulate_next_frame(cx) > 0);
            window.draw(cx).clear(cx);
        });
    }
    view.read_with(cx, |shell, cx| {
        let state = shell.state.read(cx);
        let trace = shell.trace.borrow();
        assert!(
            trace.graph_meter_paints >= paints_before + 10,
            "the meter frame must repaint the node bars per animation frame"
        );
        assert_eq!(
            trace.graph_renders, renders_before,
            "bar motion must not rebuild the cached graph page"
        );
        // A stalled publisher ingests no windows, so the delivery-gap
        // semantics hold the bar: the frames above still repaint it (see
        // the paint count) without reading the stall as a level dip.
        assert_eq!(
            state.node_meters.channel_levels(node).unwrap()[0].bar,
            bar_before,
            "a publisher stall must hold the bar instead of reading as a dip"
        );
    });
    finish_service(runtime);
}

/// The analyzer's curve is live pixels like the bars: the meter frame
/// repaints it on every animation-only frame while the cached page stays
/// flat, and once the publisher stalls past the stale fence the curve parks
/// at the floor so the loop can stand down.
#[gpui_kit::test]
fn graph_spectrum_curve_repaints_across_animation_only_frames_and_parks_when_stale(
    cx: &mut gpui_kit::TestAppContext,
) {
    use crate::service::{
        AppRequest, GraphEdit, InputSelection, ManagedDriver, ServiceGraph, ServiceRuntime,
        SessionPhase, SessionSpec,
    };
    use moiren_core::graph::NodeKind;
    use std::sync::atomic::Ordering;
    let backend = crate::service::test_backend::FakeBackend::default();
    backend.0.timed_meter_frames.store(96, Ordering::Relaxed);
    let backend_state = backend.0.clone();
    let runtime = ServiceRuntime::spawn_with_driver(ManagedDriver::new(move |_| {
        Ok(Box::new(backend.clone()))
    }))
    .unwrap();
    let handle = runtime.handle();
    // Splice an analyzer between the pan and the sink of the template graph.
    let mut graph = ServiceGraph::default();
    graph
        .edit(GraphEdit::AddNode {
            kind: NodeKind::SpectrumAnalyzer,
            channels: 2,
        })
        .unwrap();
    let snapshot = graph.snapshot();
    let find = |kind| {
        snapshot
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == kind)
            .unwrap()
    };
    let (pan, analyzer, sink) = (
        find(NodeKind::Pan),
        find(NodeKind::SpectrumAnalyzer),
        find(NodeKind::Sink),
    );
    let final_edge = snapshot
        .graph
        .edges()
        .iter()
        .find(|edge| edge.dst() == sink.id())
        .unwrap()
        .id();
    graph.edit(GraphEdit::Disconnect(final_edge)).unwrap();
    graph
        .edit(GraphEdit::Connect {
            source: pan.outputs()[0].id(),
            destination: analyzer.inputs()[0].id(),
        })
        .unwrap();
    graph
        .edit(GraphEdit::Connect {
            source: analyzer.outputs()[0].id(),
            destination: sink.inputs()[0].id(),
        })
        .unwrap();
    let spectrum = analyzer.id();
    // Pin the transform to 2048 points: the leakage shoulder asserted below
    // needs the DC bins on the display grid, and at the 8192-point default
    // they sit below its 19.7 Hz floor.
    graph
        .edit(GraphEdit::SetBuiltin {
            node: spectrum,
            state: crate::service::BuiltinState::SpectrumAnalyzer(
                moiren_engine::spectrum::SpectrumSettings {
                    fft_size: 2048,
                    hop_frames: 1024,
                },
            ),
        })
        .unwrap();
    let snapshot = graph.snapshot();
    handle
        .try_request(AppRequest::ReplaceGraph {
            graph: snapshot.graph,
            nodes: snapshot.nodes,
        })
        .unwrap();
    handle
        .try_request(AppRequest::Start(SessionSpec {
            source: InputSelection::Physical {
                endpoint_id: "input".into(),
            },
            output_endpoint_id: "output".into(),
            gain: 1.,
            pan: 0.,
            max_block_frames: 256,
        }))
        .unwrap();
    let snapshot = wait_for(Duration::from_secs(3), || {
        handle
            .try_snapshot()
            .filter(|snapshot| snapshot.phase == SessionPhase::Running)
    });
    cx.update(gpui_kit::init);
    let state = cx.new(|_| UiState::new(handle, snapshot));
    let (view, cx) = shell_with_state(cx, state);
    cx.simulate_resize(size(px(1440.), px(900.)));
    cx.update(|window, cx| window.render_frame(cx));
    // The fitted camera registers the analyzer as visible; its demand
    // reaches the engine through the bridge, and the first relayed window
    // projects a curve.
    wait_until(Duration::from_secs(5), || {
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        view.read_with(cx, |shell, cx| {
            shell.state.read(cx).node_spectra.curve(spectrum).is_some()
        })
    });
    std::thread::sleep(Duration::from_millis(900));
    for _ in 0..3 {
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
    }
    // The measurement loop below requires the analyzer to be in motion when
    // it starts: a fed-but-slow moment on a loaded runner can let the decay
    // reach rest right at the boundary, and then the arbiter legitimately
    // parks the meter frame and the per-frame repaint assertion fails
    // without any product change. Gate on confirmed motion instead.
    wait_until(Duration::from_secs(5), || {
        view.read_with(cx, |shell, cx| {
            let state = shell.state.read(cx);
            state
                .node_spectra
                .curve(spectrum)
                .is_some_and(|_| !state.node_spectra.at_rest())
        })
    });
    let (paints_before, renders_before) = view.read_with(cx, |shell, _| {
        let trace = shell.trace.borrow();
        (trace.graph_meter_paints, trace.graph_renders)
    });
    for _ in 0..10 {
        cx.update(|window, cx| {
            assert!(window.simulate_next_frame(cx) > 0);
            window.draw(cx).clear(cx);
        });
    }
    view.read_with(cx, |shell, cx| {
        let state = shell.state.read(cx);
        let trace = shell.trace.borrow();
        assert!(
            trace.graph_meter_paints >= paints_before + 10,
            "the meter frame must repaint the analyzer per animation frame"
        );
        assert_eq!(
            trace.graph_renders, renders_before,
            "curve motion must not rebuild the cached graph page"
        );
        let curve = state.node_spectra.curve(spectrum).expect("live curve");
        assert_eq!(
            curve.points.len(),
            481,
            "four samples per 1/12-octave band at 48 kHz"
        );
        assert!(!state.node_spectra.at_rest(), "a fed analyzer is in motion");
        // The fixture feeds DC: at 2048 points the first bin (23.4 Hz)
        // carries the Hann leakage near full scale, and points
        // below the transform's resolution integrate over the resolution
        // bandwidth (Hann ENBW, 35.2 Hz) around themselves: the points
        // whose window fully contains that bin read its level together,
        // then the analysis filter's response rolls off monotonically —
        // a smooth shoulder, never the nearest-bin staircase.
        assert!(
            (-6. ..=0.).contains(&f64::from(curve.points[0])),
            "the DC leakage reads at its bin: {}",
            curve.points[0]
        );
        assert!(
            (curve.points[0] - curve.points[24]).abs() < 0.05,
            "the flat top holds every point whose window contains the bin: {:?}",
            &curve.points[..=24]
        );
        assert!(
            curve.points[24] > curve.points[36] && curve.points[36] > curve.points[52],
            "the shoulder rolls off continuously: {:?}",
            &curve.points[24..=52]
        );
        assert_eq!(
            curve.points[72],
            crate::ui::monitoring::SPECTRUM_FLOOR_DB,
            "past the leakage skirt the curve rests: {:?}",
            &curve.points[64..=80]
        );
        assert!(curve.points[480] <= -90., "high end {}", curve.points[480]);
    });
    // A stalled publisher: once no window lands past the stale fence the
    // curve blanks and parks, exactly as the bars do.
    backend_state.pause_audio.store(true, Ordering::SeqCst);
    wait_until(Duration::from_secs(3), || {
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        view.read_with(cx, |shell, cx| shell.state.read(cx).node_spectra.at_rest())
    });
    finish_service(runtime);
}

/// HC-9: meter demand must follow the user's camera. Zooming until only one
/// node is on screen must drop the off-screen node from the demand set,
/// release its level subscription once the grace elapses, keep the on-screen
/// node subscribed, and restore both when the camera returns to fit.
#[gpui_kit::test]
fn zoomed_graph_camera_releases_offscreen_meter_demand_and_fit_restores_it(
    cx: &mut gpui_kit::TestAppContext,
) {
    use crate::service::{
        AppRequest, InputSelection, ManagedDriver, ServiceRuntime, SessionPhase, SessionSpec,
    };
    use std::sync::atomic::Ordering;
    let backend = crate::service::test_backend::FakeBackend::default();
    backend.0.timed_meter_frames.store(96, Ordering::Relaxed);
    let runtime = ServiceRuntime::spawn_with_driver(ManagedDriver::new(move |_| {
        Ok(Box::new(backend.clone()))
    }))
    .unwrap();
    let handle = runtime.handle();
    handle
        .try_request(AppRequest::Start(SessionSpec {
            source: InputSelection::Physical {
                endpoint_id: "input".into(),
            },
            output_endpoint_id: "output".into(),
            gain: 1.,
            pan: 0.,
            max_block_frames: 256,
        }))
        .unwrap();
    let snapshot = wait_for(Duration::from_secs(3), || {
        handle
            .try_snapshot()
            .filter(|snapshot| snapshot.phase == SessionPhase::Running)
    });
    let (near, far) = (
        snapshot.graph.graph.nodes()[0].id(),
        snapshot.graph.graph.nodes()[1].id(),
    );
    cx.update(gpui_kit::init);
    let state = cx.new(|_| UiState::new(handle, snapshot));
    let (view, cx) = shell_with_state(cx, state);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        // Park the second node far from the default layout so a 1:1 camera
        // centered on the first node leaves it thousands of pixels outside.
        shell
            .graph_view
            .node_positions
            .insert(far, (40_000., 40_000.));
        cx.notify();
    });
    render(cx);
    settle_panels(cx);
    // The fit camera shows every node, so both topics are demanded and their
    // subscriptions go live on the running session's publications.
    let topics = |view: &Entity<StudioShell>, cx: &mut VisualTestContext| {
        view.update(cx, |shell, cx| {
            let snapshot = &shell.state.read(cx).snapshot;
            (
                snapshot.signal_topics.node_levels[&near].clone(),
                snapshot.signal_topics.node_levels[&far].clone(),
            )
        })
    };
    let (near_topic, far_topic) = topics(&view, cx);
    wait_until(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell.update_node_meters(true, cx);
        });
        near_topic.business_subscribers() > 0 && far_topic.business_subscribers() > 0
    });
    // Zoom 1:1 onto the first node's card. The interaction handlers all end
    // in a camera mutation plus notify; driving the shell camera directly
    // exercises the same rebuild path.
    let bounds = render(cx);
    let (pan_x, pan_y) = view.update(cx, |shell, cx| {
        let world = CanvasWorld::positioned(
            &shell.state.read(cx).snapshot,
            &shell.graph_view.node_positions,
            &shell.graph_view.source_classes,
        );
        let card = crate::ui::pages::graph::graph_canvas::NodeLayout::new(&world.nodes[0]).card;
        (
            f32::from(bounds.size.width) / 2. - (card.origin.x + card.size.width / 2.),
            f32::from(bounds.size.height) / 2. - (card.origin.y + card.size.height / 2.),
        )
    });
    view.update(cx, |shell, cx| {
        shell.graph_view.camera = Camera {
            pan_x,
            pan_y,
            zoom: 1.,
            adjusted: true,
        };
        cx.notify();
    });
    render(cx);
    view.read_with(cx, |shell, _| {
        let points = shell.metering.node_meter_points.borrow();
        assert!(points.contains(&near), "on-screen node stays demanded");
        assert!(
            !points.contains(&far),
            "off-screen node must leave the demand set on the zoomed rebuild"
        );
    });
    // Past the 750 ms subscription grace the off-screen node's topic must
    // hold no business subscribers while the on-screen node keeps its
    // subscription polled. Drive pumps in the wait loop because the closure
    // sees no display frames.
    wait_until(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell.update_node_meters(true, cx);
        });
        far_topic.business_subscribers() == 0 && near_topic.business_subscribers() > 0
    });
    // Back to fit: the auto-fit camera shows every node again and both
    // subscriptions return.
    view.update(cx, |shell, cx| {
        shell.graph_view.camera.adjusted = false;
        cx.notify();
    });
    render(cx);
    let (near_topic, far_topic) = topics(&view, cx);
    wait_until(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell.update_node_meters(true, cx);
        });
        near_topic.business_subscribers() > 0 && far_topic.business_subscribers() > 0
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn graph_hud_overlays_register_their_rects_for_the_meter_frame(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    settle_panels(cx);
    let canvas = render(cx);
    let handle = cx.update(|window, _| window.find("library-toggle").bounds());
    let rects = view.read_with(cx, |shell, _| shell.graph_view.overlays.rects());
    assert_eq!(
        rects.len(),
        3,
        "toolbar, overview, library handle: {rects:?}"
    );
    let contains = |rect: &Bounds<Pixels>, target: Bounds<Pixels>| {
        rect.contains(&target.origin)
            && rect.contains(&(target.origin + point(target.size.width, target.size.height)))
    };
    // The editing toolbar sits 12 px inside the canvas's top-left corner
    // and spans its five controls.
    let toolbar = rects
        .iter()
        .find(|rect| {
            (f32::from(rect.origin.x - canvas.origin.x) - 12.).abs() <= 3.
                && (f32::from(rect.origin.y - canvas.origin.y) - 12.).abs() <= 3.
        })
        .unwrap_or_else(|| panic!("no toolbar rect near the canvas corner in {rects:?}"));
    assert!(f32::from(toolbar.size.width) > 150. && f32::from(toolbar.size.height) < 60.);
    // The overview hugs the canvas's bottom-right corner at its fixed width.
    let overview = rects
        .iter()
        .find(|rect| {
            let right = rect.origin.x + rect.size.width;
            let bottom = rect.origin.y + rect.size.height;
            (f32::from(canvas.origin.x + canvas.size.width - right) - 12.).abs() <= 3.
                && (f32::from(canvas.origin.y + canvas.size.height - bottom) - 12.).abs() <= 3.
        })
        .unwrap_or_else(|| panic!("no overview rect at the canvas's bottom-right in {rects:?}"));
    assert!(
        (f32::from(overview.size.width) - 164.).abs() <= 4.,
        "{overview:?}"
    );
    // The library's protruding handle is the third overlay; its rect wraps
    // the handle whole, border included, with the pixel of clearance the
    // meter frame keeps from every overlay.
    assert!(
        rects.iter().any(|rect| contains(rect, handle)),
        "no rect wraps the handle {handle:?}: {rects:?}"
    );
    finish_service(runtime);
}

#[gpui_kit::test]
fn graph_hovering_a_faulted_card_tracks_it_for_the_tooltip(cx: &mut gpui_kit::TestAppContext) {
    use crate::service::{GraphFault, GraphSubject};
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        shell.graph_view.camera = Camera {
            pan_x: 50.,
            pan_y: 90.,
            zoom: 0.89,
            adjusted: true,
        };
        cx.notify();
    });
    settle_panels(cx);
    // A fault naming the first node, delivered the way the service does.
    let target = view.update(cx, |shell, cx| {
        let mut snapshot = (*shell.state.read(cx).snapshot).clone();
        let id = snapshot.graph.graph.nodes()[0].id();
        Arc::make_mut(&mut snapshot.graph).faults.push(GraphFault {
            subject: GraphSubject::Node(id),
            cause: "Output endpoint unavailable".into(),
            hint: Some("Choose another output".into()),
        });
        shell
            .state
            .update(cx, |state, _| state.snapshot = Arc::new(snapshot));
        cx.notify();
        id
    });
    settle_panels(cx);
    // The projection carries the fault text for the tooltip, not only the
    // outline flag.
    let frame = canvas_frame(&view, cx);
    let index = frame
        .world
        .nodes
        .iter()
        .position(|node| node.node_id == Some(target))
        .expect("faulted node projected");
    assert!(frame.world.nodes[index].faulted);
    assert_eq!(
        frame.world.nodes[index].faults,
        vec![crate::ui::pages::graph::graph_canvas::CardFault {
            cause: "Output endpoint unavailable".into(),
            hint: Some("Choose another output".into()),
        }]
    );
    // An idle move over the card tracks it; the frame the notify draws
    // paints the tooltip through the meter layer.
    cx.simulate_mouse_move(node_position(&frame, index), None, Modifiers::default());
    assert_eq!(
        view.read_with(cx, |shell, _| shell.graph_view.hovered_node),
        Some(target)
    );
    render(cx);
    // Leaving every card clears it again.
    let empty = frame.bounds.origin + point(px(6.), frame.bounds.size.height - px(6.));
    cx.simulate_mouse_move(empty, None, Modifiers::default());
    assert_eq!(
        view.read_with(cx, |shell, _| shell.graph_view.hovered_node),
        None
    );
    finish_service(runtime);
}

#[gpui_kit::test]
fn graph_dragging_an_occupied_input_picks_the_wire_up_to_move_drop_or_restore_it(
    cx: &mut gpui_kit::TestAppContext,
) {
    use crate::ui::pages::graph::graph_canvas::PortDirection;
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    settle_panels(cx);
    // The default rig wires source -> gain -> pan -> sink.
    let (source, gain, pan, sink) = view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        let node = |index: usize| {
            let node = &graph.nodes()[index];
            (
                node.id(),
                node.inputs().first().map(|port| port.id()),
                node.outputs().first().map(|port| port.id()),
            )
        };
        (node(0), node(1), node(2), node(3))
    });
    let index_of = |frame: &CanvasFrame, id: moiren_core::graph::NodeId| {
        frame
            .world
            .nodes
            .iter()
            .position(|node| node.id == format!("{id:?}"))
            .unwrap()
    };
    let position = |frame: &CanvasFrame, anchor: (f32, f32)| {
        frame.bounds.origin + point(px(anchor.0), px(anchor.1))
    };
    let edges = |view: &Entity<StudioShell>, cx: &mut VisualTestContext| {
        view.read_with(cx, |shell, cx| {
            let graph = &shell.state.read(cx).snapshot.graph.graph;
            let mut routes: Vec<_> = graph
                .edges()
                .iter()
                .map(|edge| (edge.src(), edge.dst()))
                .collect();
            routes.sort();
            routes
        })
    };

    // Move: pressing gain's occupied input picks source -> gain up; the
    // drag pulls from source's output and the published frame no longer
    // paints that wire. Dropping on pan reroutes it there, displacing
    // gain -> pan, in one edit.
    let frame = canvas_frame(&view, cx);
    let gain_input = position(&frame, frame.nodes[index_of(&frame, gain.0)].inputs[0]);
    let pan_input = position(&frame, frame.nodes[index_of(&frame, pan.0)].inputs[0]);
    cx.simulate_mouse_down(gain_input, MouseButton::Left, Modifiers::default());
    view.update(cx, |shell, _| {
        let drag = shell
            .graph_gestures
            .connection_drag
            .as_ref()
            .expect("drag started");
        assert_eq!(drag.port.direction, PortDirection::Output);
        assert_eq!(drag.port.id, source.2.unwrap());
        assert_eq!(
            drag.detached.map(|picked| picked.destination),
            Some(gain.1.unwrap())
        );
    });
    cx.simulate_mouse_move(pan_input, Some(MouseButton::Left), Modifiers::default());
    render(cx);
    view.update(cx, |shell, _| {
        let frame = shell
            .graph_view
            .canvas_frame
            .read()
            .expect("canvas published");
        assert_eq!(frame.world.wires.len(), 2, "the picked wire paints free");
        assert!(
            !frame
                .world
                .wires
                .iter()
                .any(|wire| wire.dst_port == gain.1.unwrap())
        );
    });
    cx.simulate_mouse_up(pan_input, MouseButton::Left, Modifiers::default());
    wait_for_graph(&view, cx, |graph| graph.graph.edges().len() == 2);
    assert_eq!(edges(&view, cx), vec![(source.0, pan.0), (pan.0, sink.0)]);
    view.update(cx, |shell, _| {
        assert!(shell.graph_gestures.connection_drag.is_none())
    });

    // Drop: picking pan -> sink up off sink and letting go over empty
    // canvas disconnects it.
    let frame = canvas_frame(&view, cx);
    let sink_input = position(&frame, frame.nodes[index_of(&frame, sink.0)].inputs[0]);
    let void = frame.bounds.origin + point(px(40.), frame.bounds.size.height - px(40.));
    cx.simulate_mouse_down(sink_input, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(void, Some(MouseButton::Left), Modifiers::default());
    render(cx);
    cx.simulate_mouse_up(void, MouseButton::Left, Modifiers::default());
    wait_for_graph(&view, cx, |graph| graph.graph.edges().len() == 1);
    assert_eq!(edges(&view, cx), vec![(source.0, pan.0)]);

    // Restore: picking source -> pan up and dropping it back on pan's own
    // input commits nothing.
    let frame = canvas_frame(&view, cx);
    let pan_input = position(&frame, frame.nodes[index_of(&frame, pan.0)].inputs[0]);
    cx.simulate_mouse_down(pan_input, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(void, Some(MouseButton::Left), Modifiers::default());
    render(cx);
    cx.simulate_mouse_move(pan_input, Some(MouseButton::Left), Modifiers::default());
    render(cx);
    cx.simulate_mouse_up(pan_input, MouseButton::Left, Modifiers::default());
    view.update(cx, |shell, cx| {
        assert!(shell.graph_gestures.connection_drag.is_none());
        assert!(!shell.state.read(cx).pending_request);
    });
    assert_eq!(edges(&view, cx), vec![(source.0, pan.0)]);

    // An empty input still starts the reverse drag: gain's input onto
    // source's output connects source -> gain.
    let frame = canvas_frame(&view, cx);
    let gain_input = position(&frame, frame.nodes[index_of(&frame, gain.0)].inputs[0]);
    let source_output = position(&frame, frame.nodes[index_of(&frame, source.0)].outputs[0]);
    cx.simulate_mouse_down(gain_input, MouseButton::Left, Modifiers::default());
    view.update(cx, |shell, _| {
        let drag = shell
            .graph_gestures
            .connection_drag
            .as_ref()
            .expect("reverse drag started");
        assert_eq!(drag.port.direction, PortDirection::Input);
        assert!(drag.detached.is_none());
    });
    cx.simulate_mouse_move(source_output, Some(MouseButton::Left), Modifiers::default());
    render(cx);
    cx.simulate_mouse_up(source_output, MouseButton::Left, Modifiers::default());
    wait_for_graph(&view, cx, |graph| graph.graph.edges().len() == 2);
    assert_eq!(
        edges(&view, cx),
        vec![(source.0, gain.0), (source.0, pan.0)]
    );
    finish_service(runtime);
}

#[gpui_kit::test]
fn library_press_drops_the_canvas_selection_and_a_spawn_selects_only_itself(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    cx.update(|window, cx| window.render_frame(cx));
    settle_panels(cx);
    let (previous, baseline) = view.update(cx, |shell, cx| {
        let (id, baseline) = {
            let graph = &shell.state.read(cx).snapshot.graph;
            (graph.graph.nodes()[1].id(), graph.nodes.len())
        };
        shell.selection.nodes.insert(id);
        shell.selection.node = Some(id);
        cx.notify();
        (id, baseline)
    });
    cx.update(|window, cx| window.render_frame(cx));
    // Pressing a library card drops the selection before anything spawns,
    // so the old node can never ride along with the new one's first drag.
    cx.update(|window, cx| window.click("add-Gain", cx));
    view.update(cx, |shell, _| {
        assert!(
            shell.selection.nodes.is_empty(),
            "{:?}",
            shell.selection.nodes
        );
        assert!(shell.selection.node.is_none());
    });
    wait_for_graph(&view, cx, |graph| graph.nodes.len() == baseline + 1);
    // The spawn finished on that render: the new node is the whole selection.
    view.update(cx, |shell, _| {
        let spawned = shell.selection.node.expect("spawned node selected");
        assert_ne!(spawned, previous);
        assert_eq!(
            shell.selection.nodes.iter().copied().collect::<Vec<_>>(),
            vec![spawned]
        );
    });
    // The inspector keeps the selection it edits: pressing its title area
    // changes nothing.
    let inspector = cx.update(|window, _| window.find("graph-inspector").bounds());
    let title = inspector.origin + point(px(12.), px(12.));
    cx.simulate_mouse_down(title, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(title, MouseButton::Left, Modifiers::default());
    view.update(cx, |shell, _| {
        assert!(shell.selection.node.is_some());
        assert_eq!(shell.selection.nodes.len(), 1);
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn graph_binding_chip_opens_the_endpoint_menu_and_binds_from_it(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        shell.graph_view.camera = Camera {
            pan_x: 50.,
            pan_y: 90.,
            zoom: 0.89,
            adjusted: true,
        };
        cx.notify();
    });
    settle_panels(cx);
    // The sink card (last in the default rig) carries an output chip.
    let frame = canvas_frame(&view, cx);
    let sink = view.update(cx, |shell, cx| {
        shell.state.read(cx).snapshot.graph.graph.nodes()[3].id()
    });
    let index = frame
        .world
        .nodes
        .iter()
        .position(|node| node.node_id == Some(sink))
        .unwrap();
    let chip = frame.nodes[index]
        .chip
        .as_ref()
        .expect("sink carries a binding chip")
        .bounds;
    let center = frame.bounds.origin
        + point(
            px(chip.origin.x + chip.size.width / 2.),
            px(chip.origin.y + chip.size.height / 2.),
        );
    let press = |cx: &mut VisualTestContext, at: Point<Pixels>| {
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
    };
    // Pressing the chip selects its card and hangs the menu off it, without
    // starting a card drag.
    press(cx, center);
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.graph_view.binding_menu.map(|menu| menu.node),
            Some(sink)
        );
        assert_eq!(shell.selection.node, Some(sink));
        assert!(shell.graph_gestures.node_drag.is_none());
    });
    render(cx);
    cx.update(|window, _| assert!(window.find("binding-menu").visible()));
    // Escape closes it.
    cx.simulate_keystrokes("escape");
    view.update(cx, |shell, _| {
        assert!(shell.graph_view.binding_menu.is_none())
    });
    render(cx);
    cx.update(|window, _| assert!(window.try_find("binding-menu").is_none()));
    // Reopened, a pick binds the output and closes the menu; without any
    // output in the catalog a press outside the menu closes it instead.
    press(cx, center);
    render(cx);
    let outputs = view.read_with(cx, |shell, cx| {
        crate::ui::state::output_rows(&shell.state.read(cx).snapshot.catalog)
    });
    if let Some(row) = outputs.first() {
        let id = format!("chip-bind-output-{}", row.endpoint_id);
        cx.update(|window, cx| window.click(gpui_kit::SharedString::from(id), cx));
        let endpoint = row.endpoint_id.clone();
        wait_for_graph(&view, cx, |graph| {
            graph
                .node(sink)
                .is_some_and(|entry| entry.output_endpoint_id.as_deref() == Some(endpoint.as_str()))
        });
    } else {
        let outside = frame.bounds.origin + point(px(20.), frame.bounds.size.height - px(20.));
        press(cx, outside);
    }
    view.update(cx, |shell, _| {
        assert!(shell.graph_view.binding_menu.is_none())
    });
    finish_service(runtime);
}

/// Reads one surface's rendered choices — the buttons under the surface's
/// element-id namespace — as (top, label) pairs so the sequence can be
/// compared both by list order and by layout order.
fn rendered_choices(
    window: &gpui_kit::Window,
    expected: &[super::binding_choices::BindingChoice],
    namespace: &dyn Fn(&super::binding_choices::BindingTarget) -> gpui_kit::SharedString,
) -> Vec<(f32, String)> {
    expected
        .iter()
        .map(|choice| {
            let found = window
                .try_find(namespace(&choice.target))
                .unwrap_or_else(|| panic!("missing choice {}", choice.target.key()));
            (
                f32::from(found.bounds().origin.y),
                found.label().unwrap().to_string(),
            )
        })
        .collect()
}

#[gpui_kit::test]
fn binding_menu_and_inspector_list_the_same_source_choices(cx: &mut gpui_kit::TestAppContext) {
    use moiren_core::graph::NodeKind;
    // Issue #119: the chip dropdown and the inspector's Source section
    // must render the one shared ordered choice list. This pins the two
    // rendered surfaces together — same choices, same labels, same visual
    // order — so a future drift fails here instead of in front of a user.
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    let source = view.update(cx, |shell, cx| {
        let snapshot = &shell.state.read(cx).snapshot;
        let id = snapshot
            .graph
            .nodes
            .iter()
            .map(|node| node.id)
            .find(|id| {
                snapshot
                    .graph
                    .graph
                    .get_node(*id)
                    .is_ok_and(|node| node.kind() == NodeKind::Source)
            })
            .expect("default rig has a source");
        shell.selection.node = Some(id);
        shell.chrome.inspector_open = true;
        shell.chrome.sidebar_open = false;
        cx.notify();
        id
    });
    settle_panels(cx);
    // Hang the chip menu off a fabricated anchor rect: this test targets
    // list parity, not chip hit-testing (covered above).
    view.update(cx, |shell, cx| {
        shell.graph_view.binding_menu = Some(super::BindingMenu {
            node: source,
            anchor: Bounds::new(point(px(200.), px(160.)), size(px(24.), px(12.))),
        });
        cx.notify();
    });
    render(cx);
    let assert_parity = |cx: &mut VisualTestContext| {
        let expected = view.read_with(cx, |shell, cx| {
            let snapshot = &shell.state.read(cx).snapshot;
            let entry = snapshot.graph.node(source).expect("source entry");
            let stored = shell.graph_view.source_classes.get(&source).copied();
            let class = super::binding_choices::effective_source_class(snapshot, entry, stored);
            super::binding_choices::source_choices(snapshot, entry, class)
        });
        assert!(!expected.is_empty());
        cx.update(|window, _| {
            let menu = rendered_choices(window, &expected, &|target| {
                gpui_kit::SharedString::from(format!("chip-{}", target.key()))
            });
            let inspector = rendered_choices(window, &expected, &|target| target.key());
            let labels = |rows: &[(f32, String)]| {
                rows.iter()
                    .map(|(_, label)| label.clone())
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                labels(&menu),
                labels(&inspector),
                "menu and inspector lists differ"
            );
            for ((_, rendered), choice) in menu.iter().zip(expected.iter()) {
                assert_eq!(rendered, &choice.label);
            }
            // Both surfaces lay the entries out top-to-bottom in list
            // order; sorting by layout position reproduces the sequence.
            let assert_layout_order = |surface: &str, rows: &[(f32, String)]| {
                let mut by_layout = rows.to_vec();
                by_layout.sort_by_key(|(top, _)| top.to_bits());
                assert_eq!(
                    by_layout.iter().map(|(_, label)| label).collect::<Vec<_>>(),
                    rows.iter().map(|(_, label)| label).collect::<Vec<_>>(),
                    "{surface} renders the choices out of order"
                );
            };
            assert_layout_order("menu", &menu);
            assert_layout_order("inspector", &inspector);
        });
        expected
    };
    // The default rig binds its source to the tone generator, so the
    // picker leads with the matching Clear entry.
    let expected = assert_parity(cx);
    assert_eq!(
        expected.first().map(|choice| choice.label.as_str()),
        Some("Clear binding")
    );
    assert!(
        expected
            .iter()
            .any(|choice| choice.label == "Tone generator · 440 Hz")
    );
    // Clearing the binding shrinks both lists the same way: the Clear
    // entry disappears and the tone generator leads. The rig's source was
    // materialized as a tone node by the render sync, and clearing never
    // re-classes it — the stored class is the identity, not the binding.
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(crate::service::AppRequest::EditGraph(
                crate::service::GraphEdit::ClearBinding(source),
            ));
        });
    });
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(source)
            .is_some_and(|entry| entry.source.is_none())
    });
    let expected = assert_parity(cx);
    assert_eq!(
        expected.first().map(|choice| choice.label.as_str()),
        Some("Tone generator · 440 Hz")
    );
    finish_service(runtime);
}

#[gpui_kit::test]
fn right_click_opens_the_node_context_menu_and_delete_removes_the_node(
    cx: &mut gpui_kit::TestAppContext,
) {
    use gpui_kit::{Modifiers, MouseButton};
    use moiren_core::graph::NodeKind;
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    let node = add_node(&view, cx, NodeKind::Gain);
    let frame = canvas_frame(&view, cx);
    let index = frame
        .world
        .nodes
        .iter()
        .position(|n| n.node_id == Some(node))
        .expect("projected card");
    let at = node_position(&frame, index);
    // Right press + release within the drag threshold opens the menu.
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::default());
    render(cx);
    cx.update(|window, _| assert!(window.find("context-menu").visible()));
    // Delete removes the node and closes the menu.
    cx.update(|window, cx| window.click("context-menu-delete", cx));
    wait_until(Duration::from_secs(2), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell.state.read(cx).snapshot.graph.node(node).is_none()
        })
    });
    render(cx);
    cx.update(|window, _| assert!(window.try_find("context-menu").is_none()));
    finish_service(runtime);
}

#[gpui_kit::test]
fn context_menu_actions_open_the_inspector_rename_and_tint(cx: &mut gpui_kit::TestAppContext) {
    use gpui_kit::{Modifiers, MouseButton};
    use moiren_core::graph::NodeKind;
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    let node = add_node(&view, cx, NodeKind::Eq);
    let frame = canvas_frame(&view, cx);
    let index = frame
        .world
        .nodes
        .iter()
        .position(|n| n.node_id == Some(node))
        .expect("projected card");
    let at = node_position(&frame, index);
    let right_click = |cx: &mut VisualTestContext| {
        cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::default());
        cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::default());
        render(cx);
    };
    // 详情 selects the node and opens the inspector.
    right_click(cx);
    cx.update(|window, cx| window.click("context-menu-inspector", cx));
    render(cx);
    view.update(cx, |shell, _| {
        assert!(shell.chrome.inspector_open);
        assert_eq!(shell.selection.node, Some(node));
        assert!(shell.graph_view.context_menu.is_none());
    });
    // 重命名 enters the inline editor seeded with the label.
    right_click(cx);
    cx.update(|window, cx| window.click("context-menu-rename", cx));
    render(cx);
    view.update(cx, |shell, cx| {
        assert_eq!(shell.inspector.read(cx).node_name_editing, Some(node));
    });
    // 调色 rides straight in the menu: the swatches are visible on open
    // and picking one applies the tint.
    right_click(cx);
    cx.update(|window, _| assert!(window.find("node-tint-0").visible()));
    cx.update(|window, cx| window.click("node-tint-0", cx));
    wait_until(Duration::from_secs(2), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell
                .state
                .read(cx)
                .snapshot
                .graph
                .node(node)
                .and_then(|entry| entry.tint)
                == Some(0)
        })
    });
    render(cx);
    cx.update(|window, _| assert!(window.try_find("context-menu").is_none()));
    finish_service(runtime);
}

#[gpui_kit::test]
fn background_right_click_arranges_and_the_three_dot_opens_the_same_menu(
    cx: &mut gpui_kit::TestAppContext,
) {
    use gpui_kit::{Modifiers, MouseButton};
    use moiren_core::graph::NodeKind;
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    let node = add_node(&view, cx, NodeKind::Gain);
    // Park the node far off-axis so arrange has somewhere to move it.
    view.update(cx, |shell, cx| {
        shell.graph_view.node_positions.insert(node, (600., 400.));
        cx.notify();
    });
    render(cx);
    // The three-dot glyph opens the same menu as a right click.
    let frame = canvas_frame(&view, cx);
    let index = frame
        .world
        .nodes
        .iter()
        .position(|n| n.node_id == Some(node))
        .expect("projected card");
    let card = frame.nodes[index].card;
    let dot = frame.bounds.origin
        + point(
            px(card.origin.x + card.size.width - 14.),
            px(card.origin.y + 14.),
        );
    cx.simulate_mouse_down(dot, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(dot, MouseButton::Left, Modifiers::default());
    render(cx);
    cx.update(|window, _| assert!(window.find("context-menu").visible()));
    view.update(cx, |shell, _| {
        assert!(shell.graph_view.context_menu.is_some())
    });
    // The occluding menu page closes on any outside press, so the next
    // background right-click starts from a closed menu.
    cx.simulate_keystrokes("escape");
    render(cx);
    cx.update(|window, _| assert!(window.try_find("context-menu").is_none()));
    // A background right-click offers arrange, which moves the parked node
    // and closes the menu. The fit camera pulls the parked card into view,
    // so the background press goes to the canvas's lower-left corner, away
    // from every fitted card.
    let far = point(px(350.), px(900.));
    cx.simulate_mouse_down(far, MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(far, MouseButton::Right, Modifiers::default());
    render(cx);
    cx.update(|window, cx| window.click("context-menu-arrange", cx));
    wait_until(Duration::from_secs(2), || {
        view.update(cx, |shell, _| {
            shell.graph_view.node_positions.get(&node).copied() != Some((600., 400.))
        })
    });
    render(cx);
    cx.update(|window, _| assert!(window.try_find("context-menu").is_none()));
    finish_service(runtime);
}

#[gpui_kit::test]
fn escape_closes_the_context_menu(cx: &mut gpui_kit::TestAppContext) {
    use gpui_kit::{Modifiers, MouseButton};
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    let frame = canvas_frame(&view, cx);
    let at = node_position(&frame, 0);
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::default());
    render(cx);
    cx.update(|window, _| assert!(window.find("context-menu").visible()));
    cx.simulate_keystrokes("escape");
    view.update(cx, |shell, _| {
        assert!(shell.graph_view.context_menu.is_none())
    });
    render(cx);
    cx.update(|window, _| assert!(window.try_find("context-menu").is_none()));
    finish_service(runtime);
}

#[gpui_kit::test]
fn dragging_a_card_snaps_to_a_neighbor_edge_and_the_horizontal_axis(
    cx: &mut gpui_kit::TestAppContext,
) {
    use moiren_core::graph::NodeKind;
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    let first = add_node(&view, cx, NodeKind::Gain);
    let second = add_node(&view, cx, NodeKind::Eq);
    view.update(cx, |shell, cx| {
        shell.graph_view.node_positions.insert(first, (0., 0.));
        shell.graph_view.node_positions.insert(second, (400., 300.));
        cx.notify();
    });
    render(cx);
    // World-space geometry (frame.nodes are screen-projected; the snap
    // math runs in world units).
    let (grab, raw_dx, raw_dy, first_right, second_height) = view.update(cx, |shell, _cx| {
        let frame = shell.graph_view.canvas_frame.read().unwrap().clone();
        let zoom = frame.camera.zoom;
        let world_card = |id: moiren_core::graph::NodeId| {
            let node = frame
                .world
                .nodes
                .iter()
                .find(|node| node.node_id == Some(id))
                .expect("projected card");
            crate::ui::pages::graph::graph_canvas::NodeLayout::new(node).card
        };
        let first_card = world_card(first);
        let second_card = world_card(second);
        let to_screen = |world: (f32, f32)| {
            let canvas = frame.camera.world_to_canvas(world);
            point(
                px(canvas.0 + f32::from(frame.bounds.origin.x)),
                px(canvas.1 + f32::from(frame.bounds.origin.y)),
            )
        };
        let grab = to_screen((
            second_card.origin.x + second_card.size.width / 2.,
            second_card.origin.y + second_card.size.height / 2.,
        ));
        // The raw drop leaves second's left edge 4 screen px short of
        // first's right edge and its middle exactly on the axis — both
        // within the 6 screen px threshold, so snap closes both gaps.
        let raw_dx =
            (first_card.origin.x + first_card.size.width - 4. / zoom) - second_card.origin.x;
        let raw_dy = -(second_card.origin.y + second_card.size.height / 2.);
        (
            grab,
            raw_dx,
            raw_dy,
            first_card.origin.x + first_card.size.width,
            second_card.size.height,
        )
    });
    cx.simulate_mouse_down(grab, MouseButton::Left, Modifiers::default());
    // The press anchors the drag at the shell's recorded cursor, which may
    // sit a hair off the frame-derived grab: read the real anchor back and
    // drop exactly raw_dx/raw_dy (world) away from it.
    let (anchor, zoom) = view.read_with(cx, |shell, _| {
        (
            shell
                .graph_gestures
                .node_drag
                .map(|(_, x, y)| (x, y))
                .expect("card drag armed"),
            shell.graph_view.camera.zoom,
        )
    });
    let drop = point(px(anchor.0 + raw_dx * zoom), px(anchor.1 + raw_dy * zoom));
    cx.simulate_mouse_move(drop, Some(MouseButton::Left), Modifiers::default());
    render(cx);
    view.update(cx, |shell, _| {
        let guides = shell
            .graph_gestures
            .drag_guides
            .expect("aligned drag paints guides");
        assert!(
            guides.x.is_some() && guides.y.is_some(),
            "guides={guides:?}"
        );
    });
    cx.simulate_mouse_up(drop, MouseButton::Left, Modifiers::default());
    view.update(cx, |shell, _| {
        // Guides clear with the gesture; both axes snapped exactly.
        assert!(shell.graph_gestures.drag_guides.is_none());
        let dx =
            shell.graph_view.node_positions[&second].0 - shell.graph_view.node_positions[&first].0;
        let dy = shell.graph_view.node_positions[&second].1;
        assert!(
            (dx - first_right).abs() < 0.5,
            "left edge should align with first's right edge: dx={dx}"
        );
        assert!(
            (dy + second_height / 2.).abs() < 0.5,
            "middle should sit on the axis: dy={dy}"
        );
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn dragging_off_a_snap_target_releases_past_the_threshold(cx: &mut gpui_kit::TestAppContext) {
    use moiren_core::graph::NodeKind;
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    let first = add_node(&view, cx, NodeKind::Gain);
    let second = add_node(&view, cx, NodeKind::Eq);
    view.update(cx, |shell, cx| {
        shell.graph_view.node_positions.insert(first, (0., 0.));
        shell.graph_view.node_positions.insert(second, (400., 300.));
        cx.notify();
    });
    render(cx);
    let (grab, raw_dx, first_right) = view.update(cx, |shell, _cx| {
        let frame = shell.graph_view.canvas_frame.read().unwrap().clone();
        let zoom = frame.camera.zoom;
        let card = |id: moiren_core::graph::NodeId| {
            let node = frame
                .world
                .nodes
                .iter()
                .find(|node| node.node_id == Some(id))
                .expect("projected card");
            crate::ui::pages::graph::graph_canvas::NodeLayout::new(node).card
        };
        let first_card = card(first);
        let second_card = card(second);
        let grab_canvas = frame.camera.world_to_canvas((
            second_card.origin.x + second_card.size.width / 2.,
            second_card.origin.y + second_card.size.height / 2.,
        ));
        let grab = point(
            px(grab_canvas.0 + f32::from(frame.bounds.origin.x)),
            px(grab_canvas.1 + f32::from(frame.bounds.origin.y)),
        );
        // One move lands second's left edge 4 screen px short of first's
        // right edge; the snap closes the gap and bakes the offset in.
        let raw_dx =
            (first_card.origin.x + first_card.size.width - 4. / zoom) - second_card.origin.x;
        (grab, raw_dx, first_card.origin.x + first_card.size.width)
    });
    cx.simulate_mouse_down(grab, MouseButton::Left, Modifiers::default());
    let (anchor, zoom) = view.read_with(cx, |shell, _| {
        (
            shell
                .graph_gestures
                .node_drag
                .map(|(_, x, y)| (x, y))
                .expect("card drag armed"),
            shell.graph_view.camera.zoom,
        )
    });
    let aligned = point(px(anchor.0 + raw_dx * zoom), px(anchor.1));
    cx.simulate_mouse_move(aligned, Some(MouseButton::Left), Modifiers::default());
    // Single-px steps away from the target: within the 6 screen px
    // threshold the card stays pinned on the alignment, then it lets go
    // and follows the free path again — a snapped card must not re-match
    // the same target on every sub-threshold step. Positions are frozen
    // during the drag (audit A-1): the dragged card's live left edge reads
    // stored x plus the gesture offset.
    let stored_x = view.read_with(cx, |shell, _| shell.graph_view.node_positions[&second].0);
    for step in 1..=12u32 {
        let at = point(px(anchor.0 + raw_dx * zoom + step as f32), px(anchor.1));
        cx.simulate_mouse_move(at, Some(MouseButton::Left), Modifiers::default());
        if step == 4 {
            view.update(cx, |shell, _| {
                let guides = shell
                    .graph_gestures
                    .drag_guides
                    .expect("still within the threshold");
                assert!(guides.x.is_some(), "guides={guides:?}");
                let left = stored_x + shell.graph_gestures.node_drag_offset.0;
                assert!(
                    (left - first_right).abs() < 0.1,
                    "pinned on the alignment: left={left}"
                );
            });
        }
    }
    view.update(cx, |shell, _| {
        // Twelve 1-px steps against a target reached with a 4-px gap: the
        // free path sits 8 screen px past the alignment, beyond the 6 px
        // threshold — the snap released and the card follows the cursor.
        assert!(
            shell
                .graph_gestures
                .drag_guides
                .and_then(|guides| guides.x)
                .is_none(),
            "guides={:?}",
            shell.graph_gestures.drag_guides
        );
        let left = stored_x + shell.graph_gestures.node_drag_offset.0;
        let expected = first_right + (12. - 4.) / zoom;
        assert!(
            (left - expected).abs() < 0.5,
            "free path: left={left} expected={expected}"
        );
        // The stored positions have not moved mid-drag; the offset commits
        // at release.
        assert!(
            (shell.graph_view.node_positions[&second].0 - stored_x).abs() < 0.001,
            "positions stay frozen during the drag"
        );
    });
    cx.simulate_mouse_up(
        point(px(anchor.0 + raw_dx * zoom + 12.), px(anchor.1)),
        MouseButton::Left,
        Modifiers::default(),
    );
    view.update(cx, |shell, _| {
        let left = shell.graph_view.node_positions[&second].0;
        let expected = first_right + (12. - 4.) / zoom;
        assert!(
            (left - expected).abs() < 0.5,
            "release commits the offset: left={left} expected={expected}"
        );
        assert_eq!(
            shell.graph_gestures.node_drag_offset,
            (0., 0.),
            "the offset resets with the gesture"
        );
    });
    finish_service(runtime);
}

/// == audit A-1: gesture frames must not rebuild the cached page ==
/// One cache-isolated frame (the helpers below refresh the whole window,
/// which rebuilds every panel regardless of the caches).
fn census_shapes(view: &Entity<StudioShell>, cx: &mut VisualTestContext) -> usize {
    view.read_with(cx, |shell, _| shell.graph_view.shapes.borrow().shapes)
}

fn gesture_paints(view: &Entity<StudioShell>, cx: &mut VisualTestContext) -> usize {
    view.read_with(cx, |shell, _| shell.trace.borrow().graph_gesture_paints)
}

/// A card drag paints the dragged selection through the hot layer at the
/// gesture's live offset: the page key freezes for the whole drag (positions
/// commit only at release), so drag frames replay the cached canvas while
/// the gesture overlay paints — exactly one rebuild at drag start (the
/// cached canvas hides the dragged entities), zero through the moves, one at
/// release (the offset commits and the cached canvas paints the settled
/// cards).
#[gpui_kit::test]
fn node_drag_frames_rebuild_nothing_and_paint_through_the_hot_layer(
    cx: &mut gpui_kit::TestAppContext,
) {
    use moiren_core::graph::NodeKind;
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    let node = add_node(&view, cx, NodeKind::Gain);
    view.update(cx, |shell, cx| {
        shell.graph_view.node_positions.insert(node, (400., 300.));
        cx.notify();
    });
    render(cx);
    let frame = canvas_frame(&view, cx);
    let index = frame
        .world
        .nodes
        .iter()
        .position(|card| card.node_id == Some(node))
        .expect("projected card");
    let grab = node_position(&frame, index);
    // Alt bypasses snapping so the drag never crosses a snap target (a
    // guide transition legitimately rebuilds — it is not a gesture frame).
    let alt = Modifiers {
        alt: true,
        ..Default::default()
    };
    cx.simulate_mouse_down(grab, MouseButton::Left, Modifiers::default());
    render(cx);
    let baseline_renders = view.read_with(cx, |shell, _| shell.trace.borrow().graph_renders);
    let stored = view.read_with(cx, |shell, _| shell.graph_view.node_positions[&node]);
    let baseline_rebuilds = controls_rebuilds(&view, cx);
    let baseline_paints = gesture_paints(&view, cx);
    for step in 1..=6u32 {
        cx.simulate_mouse_move(
            point(
                px(f32::from(grab.x) + step as f32 * 8.),
                px(f32::from(grab.y) + step as f32 * 5.),
            ),
            Some(MouseButton::Left),
            alt,
        );
        cached_frame(cx);
    }
    let offset = view.read_with(cx, |shell, _| shell.graph_gestures.node_drag_offset);
    let mid_rebuilds = controls_rebuilds(&view, cx);
    let mid_paints = gesture_paints(&view, cx);
    let mid_positions = view.read_with(cx, |shell, _| shell.graph_view.node_positions[&node]);
    assert!(
        offset.0.abs() > 1. || offset.1.abs() > 1.,
        "the drag carries a live offset: {offset:?}"
    );
    assert_eq!(
        mid_rebuilds, baseline_rebuilds,
        "drag frames must not rebuild the cached page"
    );
    assert!(
        mid_paints >= baseline_paints + 6,
        "the gesture overlay must paint per drag frame"
    );
    assert_eq!(
        mid_positions, stored,
        "positions stay frozen during the drag"
    );
    cx.simulate_mouse_up(
        point(px(f32::from(grab.x) + 48.), px(f32::from(grab.y) + 30.)),
        MouseButton::Left,
        alt,
    );
    cached_frame(cx);
    view.read_with(cx, |shell, _| {
        assert_eq!(
            shell.graph_gestures.node_drag_offset,
            (0., 0.),
            "the offset resets with the gesture"
        );
        let committed = shell.graph_view.node_positions[&node];
        assert!(
            (committed.0 - (stored.0 + offset.0)).abs() < 0.01
                && (committed.1 - (stored.1 + offset.1)).abs() < 0.01,
            "release commits the offset: {committed:?} vs {:?}",
            (stored.0 + offset.0, stored.1 + offset.1)
        );
        assert!(
            shell.trace.borrow().graph_renders > baseline_renders,
            "the release must repaint the cached canvas at the settled cards"
        );
    });
    finish_service(runtime);
}

/// A connection drag paints its ghost and verdict through the hot layer from
/// the drag's live cursor: the key carries the drag's identity, not its
/// cursor, so the moves cost no rebuilds. Picking an edge up off its input
/// drops that wire from the cached world exactly once (at drag start) and
/// puts it back at release; releasing on the same input leaves the edge
/// untouched.
#[gpui_kit::test]
fn connection_drag_frames_rebuild_nothing_and_paint_through_the_hot_layer(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        shell.graph_view.camera = Camera {
            pan_x: 50.,
            pan_y: 90.,
            zoom: 0.89,
            adjusted: true,
        };
        cx.notify();
    });
    settle_panels(cx);
    let edge_before = view.read_with(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        let edge = &graph.edges()[0];
        (
            edge.id(),
            edge.src(),
            edge.dst(),
            edge.dst_port(),
            graph.edges().len(),
        )
    });
    let frame = canvas_frame(&view, cx);
    let (destination_index, input_index) = view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        let destination = graph
            .nodes()
            .iter()
            .find(|node| node.inputs().iter().any(|port| port.id() == edge_before.3))
            .unwrap();
        let input_index = destination
            .inputs()
            .iter()
            .position(|port| port.id() == edge_before.3)
            .unwrap();
        let destination_index = frame
            .world
            .nodes
            .iter()
            .position(|card| card.id == format!("{:?}", destination.id()))
            .unwrap();
        (destination_index, input_index)
    });
    let grab = frame.bounds.origin
        + point(
            px(frame.nodes[destination_index].inputs[input_index].0),
            px(frame.nodes[destination_index].inputs[input_index].1),
        );
    let worlds_before_down = view.read_with(cx, |shell, _| shell.graph_view.world_builds);
    cx.simulate_mouse_down(grab, MouseButton::Left, Modifiers::default());
    render(cx);
    // Absorb the retained-frame bookkeeping the drag-start render can spend
    // one frame later, so the measured window starts settled.
    for _ in 0..3 {
        cached_frame(cx);
    }
    let baseline_rebuilds = controls_rebuilds(&view, cx);
    let baseline_paints = gesture_paints(&view, cx);
    let baseline_worlds = view.read_with(cx, |shell, _| shell.graph_view.world_builds);
    // The picked-up edge is out of the cached world already.
    assert_eq!(
        baseline_worlds,
        worlds_before_down + 1,
        "the detached drag must re-project the world exactly once at start"
    );
    // The shared frame is the one the cached canvas painted: it must carry
    // the world with the picked-up wire dropped.
    let shared_wires = view.read_with(cx, |shell, _| {
        shell
            .graph_view
            .canvas_frame
            .read()
            .map(|frame| frame.world.wires.len())
    });
    assert_eq!(
        shared_wires,
        Some(edge_before.4 - 1),
        "the picked-up edge must not paint from the cached canvas"
    );
    for step in 1..=5u32 {
        cx.simulate_mouse_move(
            point(
                px(f32::from(grab.x) + step as f32 * 24.),
                px(f32::from(grab.y) - step as f32 * 18.),
            ),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cached_frame(cx);
    }
    let mid_rebuilds = controls_rebuilds(&view, cx);
    let mid_paints = gesture_paints(&view, cx);
    let mid_worlds = view.read_with(cx, |shell, _| shell.graph_view.world_builds);
    assert_eq!(
        mid_rebuilds, baseline_rebuilds,
        "connection drag frames must not rebuild the cached page"
    );
    assert!(
        mid_paints >= baseline_paints + 5,
        "the ghost must paint per connection drag frame"
    );
    assert_eq!(
        mid_worlds, baseline_worlds,
        "the world stays cached while only the cursor moves"
    );
    cx.simulate_mouse_up(grab, MouseButton::Left, Modifiers::default());
    cached_frame(cx);
    view.read_with(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        assert_eq!(
            graph.edges().len(),
            edge_before.4,
            "releasing on the detached input keeps the edge"
        );
        assert!(
            graph
                .edges()
                .iter()
                .any(|edge| edge.src() == edge_before.1 && edge.dst() == edge_before.2),
            "the picked-up edge survives the drag"
        );
        assert_eq!(
            shell.graph_view.world_builds,
            baseline_worlds + 1,
            "release puts the wire back with one re-projection"
        );
    });
    finish_service(runtime);
}

/// Pan frames change only the camera: the page key changes (the cached
/// canvas must repaint at the shifted camera) but the world — the expensive
/// projection — must come back from the cache until something it contains
/// actually moves.
#[gpui_kit::test]
fn pan_frames_reuse_the_cached_world(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    render(cx);
    settle_panels(cx);
    view.update(cx, |_, cx| cx.notify());
    cached_frame(cx);
    let baseline = view.read_with(cx, |shell, _| {
        let trace = shell.trace.borrow();
        (shell.graph_view.world_builds, trace.graph_renders)
    });
    for step in 1..=5u32 {
        view.update(cx, |shell, cx| {
            shell
                .graph_view
                .camera
                .pan_by(step as f32 * 12., step as f32 * 7.);
            cx.notify();
        });
        cached_frame(cx);
    }
    view.read_with(cx, |shell, _| {
        let trace = shell.trace.borrow();
        assert_eq!(
            shell.graph_view.world_builds, baseline.0,
            "pan frames must not re-project the world"
        );
        assert!(
            trace.graph_renders > baseline.1,
            "the cached canvas still repaints at the shifted camera"
        );
    });
    // Something the world contains moved: the cache must give way.
    let node = view.read_with(cx, |shell, cx| {
        shell.state.read(cx).snapshot.graph.graph.nodes()[0].id()
    });
    view.update(cx, |shell, cx| {
        shell.graph_view.node_positions.insert(node, (999., 999.));
        cx.notify();
    });
    cached_frame(cx);
    view.read_with(cx, |shell, _| {
        assert_eq!(
            shell.graph_view.world_builds,
            baseline.0 + 1,
            "a position change must re-project the world"
        );
    });
    finish_service(runtime);
}

/// The canvas painters' text shaping cache absorbs a full repaint: a
/// rebuild re-paints every visible card's labels at the same zoom, and none
/// of them may run the shaper again (audit A-1 — the same lines used to
/// re-shape, overflowing titles re-running the truncation binary search, on
/// every display frame).
#[gpui_kit::test]
fn canvas_repaints_reuse_their_shaped_text(cx: &mut gpui_kit::TestAppContext) {
    use moiren_core::graph::NodeKind;
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    add_node(&view, cx, NodeKind::Gain);
    render(cx);
    settle_panels(cx);
    view.update(cx, |_, cx| cx.notify());
    cached_frame(cx);
    let baseline = census_shapes(&view, cx);
    assert!(baseline > 0, "the first paint shaped the cards' labels");
    // A selection change forces a genuine rebuild: the cached canvas
    // re-paints every visible card at the same zoom.
    let node = view.read_with(cx, |shell, cx| {
        shell.state.read(cx).snapshot.graph.graph.nodes()[0].id()
    });
    view.update(cx, |shell, cx| {
        shell.selection.nodes.insert(node);
        shell.selection.node = Some(node);
        cx.notify();
    });
    cached_frame(cx);
    assert_eq!(
        census_shapes(&view, cx),
        baseline,
        "a repaint at the same zoom must shape nothing new"
    );
    finish_service(runtime);
}

/// A zoom change re-projects every label at a new font size, so the repaint
/// must run the shaper again: the cache keys by style, and a hit here would
/// paint the previous zoom's glyphs inside the new bounds — every card's
/// text at the stale scale while its geometry scales correctly.
#[gpui_kit::test]
fn canvas_zoom_repaints_shape_their_labels_again(cx: &mut gpui_kit::TestAppContext) {
    use moiren_core::graph::NodeKind;
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    add_node(&view, cx, NodeKind::Gain);
    render(cx);
    settle_panels(cx);
    view.update(cx, |_, cx| cx.notify());
    cached_frame(cx);
    let baseline = census_shapes(&view, cx);
    assert!(baseline > 0, "the first paint shaped the cards' labels");
    view.update(cx, |shell, cx| {
        shell.graph_view.camera.zoom = 1.5;
        shell.graph_view.camera.adjusted = true;
        cx.notify();
    });
    cached_frame(cx);
    assert!(
        census_shapes(&view, cx) > baseline,
        "a zoom change must re-shape the labels at the new size"
    );
    // And the cache still absorbs an unchanged repaint at the new zoom.
    let zoomed = census_shapes(&view, cx);
    view.update(cx, |_, cx| cx.notify());
    cached_frame(cx);
    assert_eq!(
        census_shapes(&view, cx),
        zoomed,
        "an unchanged repaint at the new zoom must shape nothing new"
    );
    finish_service(runtime);
}

/// Use the real pinch handler and painter, but no Windows input driver or
/// audio hardware: nearby camera scales must not each shape a new text set.
#[gpui_kit::test]
fn continuous_pinch_does_not_shape_a_new_text_set_per_frame(cx: &mut gpui_kit::TestAppContext) {
    use moiren_core::graph::NodeKind;
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    add_node(&view, cx, NodeKind::Gain);
    view.update(cx, |shell, cx| {
        shell.graph_view.camera = Camera {
            zoom: 1.,
            adjusted: true,
            ..shell.graph_view.camera
        };
        cx.notify();
    });
    render(cx);
    settle_panels(cx);
    cached_frame(cx);
    let frame = canvas_frame(&view, cx);
    let position = frame.bounds.origin + point(px(600.), px(600.));
    assert!(frame.bounds.contains(&position));
    let before = census_shapes(&view, cx);
    assert!(before > 0, "visible labels exercise the shaper");

    for _ in 0..64 {
        cx.simulate_event(PinchEvent {
            position,
            delta: 0.0001,
            modifiers: Modifiers::default(),
            phase: TouchPhase::Moved,
        });
        cached_frame(cx);
    }

    let zoom = canvas_frame(&view, cx).camera.zoom;
    let new_shapes = census_shapes(&view, cx) - before;
    finish_service(runtime);
    let expected = crate::ui::scroll_policy::pinch_zoom_factor(0.0001).powi(64);
    assert!((zoom - expected).abs() < 0.0002, "{zoom} != {expected}");
    assert!(
        new_shapes <= before * 2,
        "nearby scales shaped {new_shapes} new lines; initial paint shaped {before}"
    );
}

/// A real pinch sweep crosses enough different sizes that quarter-pixel
/// keys alone cannot keep a single gesture's text cache population small.
#[gpui_kit::test]
fn wide_pinch_reuses_text_until_the_gesture_settles(cx: &mut gpui_kit::TestAppContext) {
    use moiren_core::graph::NodeKind;
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    add_node(&view, cx, NodeKind::Gain);
    view.update(cx, |shell, cx| {
        shell.graph_view.camera = Camera {
            zoom: 1.,
            adjusted: true,
            ..shell.graph_view.camera
        };
        cx.notify();
    });
    render(cx);
    settle_panels(cx);
    cached_frame(cx);
    let frame = canvas_frame(&view, cx);
    let anchor = (600., 600.);
    let world_anchor = frame.camera.canvas_to_world(anchor);
    let position = frame.bounds.origin + point(px(anchor.0), px(anchor.1));
    assert!(frame.bounds.contains(&position));
    let before = census_shapes(&view, cx);
    let raster_before = cx.update(|window, _| window.canvas_glyph_count());
    assert!(before > 0 && raster_before > 0);

    for step in 0..64 {
        let phase = if step == 0 {
            TouchPhase::Started
        } else {
            TouchPhase::Moved
        };
        cx.simulate_event(PinchEvent {
            position,
            delta: 0.006,
            modifiers: Modifiers::default(),
            phase,
        });
        cached_frame(cx);
        if step == 31 {
            // A held gesture can pause without ending. Only the real end
            // should allocate the final-size glyphs.
            cx.executor().advance_clock(Duration::from_millis(200));
            cached_frame(cx);
            assert_eq!(
                view.read_with(cx, |shell, _| shell.graph_view.shapes.borrow().preview_zoom),
                Some(1.)
            );
        }
    }

    let added = census_shapes(&view, cx) - before;
    let raster_added = cx
        .update(|window, _| window.canvas_glyph_count())
        .saturating_sub(raster_before);
    let moved = canvas_frame(&view, cx).camera;
    let projected_anchor = moved.world_to_canvas(world_anchor);
    assert_close(projected_anchor.0, anchor.0);
    assert_close(projected_anchor.1, anchor.1);
    let outside_canvas = point(frame.bounds.left() - px(10.), frame.bounds.top() - px(10.));
    cx.simulate_event(PinchEvent {
        position: outside_canvas,
        delta: 0.,
        modifiers: Modifiers::default(),
        phase: TouchPhase::Ended,
    });
    cached_frame(cx);
    let settled = canvas_frame(&view, cx).camera;
    let settled_zoom = settled.zoom;
    let total = census_shapes(&view, cx) - before;
    view.read_with(cx, |shell, _| {
        assert!(shell.graph_view.shapes.borrow().preview_zoom.is_none());
        assert!(!shell.graph_view.text_pinch_active);
    });

    // Wheels don't send a pinch end. They still settle after a quiet period.
    cx.simulate_event(ScrollWheelEvent {
        position,
        delta: ScrollDelta::Lines(point(0., 1.)),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
    });
    cached_frame(cx);
    view.read_with(cx, |shell, _| {
        assert_eq!(
            shell.graph_view.shapes.borrow().preview_zoom,
            Some(settled_zoom)
        );
    });
    cx.executor().advance_clock(Duration::from_millis(200));
    cached_frame(cx);
    view.read_with(cx, |shell, _| {
        assert!(shell.graph_view.shapes.borrow().preview_zoom.is_none());
    });
    finish_service(runtime);
    assert!(
        moved.zoom > 1.4,
        "the geometry zoom must continue during the pinch"
    );
    assert_eq!(moved, settled, "settling text must not move the camera");
    assert!(
        added <= before * 2,
        "gesture produced {added} new shapes; initial paint produced {before}"
    );
    assert!(
        total > added,
        "settled text must be reshaped at the final scale"
    );
    eprintln!(
        "wide pinch: {added} extra shaping calls, {raster_added} new glyph raster keys, {total} shaping calls including settle"
    );
    assert!(
        raster_added <= 64,
        "gesture inserted {raster_added} glyph raster keys"
    );
}

/// Settled zooms, unlike intermediate frames, still need crisp glyphs at
/// their own size. Repeated stops must not retain all those old variants.
#[gpui_kit::test]
fn settled_zoom_does_not_retain_every_raster_size(cx: &mut gpui_kit::TestAppContext) {
    use moiren_core::graph::NodeKind;
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    add_node(&view, cx, NodeKind::Gain);
    render(cx);
    settle_panels(cx);
    let initial_global = cx.update(|window, _| {
        window.set_canvas_glyph_test_limit(64);
        window.text_system().raster_bounds_count()
    });
    let mut max_entries = 0;
    let mut last_entries = 0;
    for step in 0..120 {
        view.update(cx, |shell, cx| {
            shell.graph_view.camera = Camera {
                zoom: 0.8 + (step % 60) as f32 * 0.02,
                adjusted: true,
                ..shell.graph_view.camera
            };
            cx.notify();
        });
        cached_frame(cx);
        last_entries = cx.update(|window, _| {
            assert!(
                window.canvas_glyphs_are_present(),
                "a retained tile was evicted"
            );
            window.canvas_glyph_count()
        });
        max_entries = max_entries.max(last_entries);
    }
    // Replay the final frame without invalidating its cached view.
    cached_frame(cx);
    cx.update(|window, _| {
        assert!(window.canvas_glyphs_are_present());
        assert_eq!(window.canvas_glyph_count(), last_entries);
        assert_eq!(window.text_system().raster_bounds_count(), initial_global);
    });
    finish_service(runtime);
    eprintln!("120 settled paints: at most {max_entries} window-local keys; {last_entries} at end");
    assert!(
        max_entries <= 64,
        "settled sizes retained {max_entries} glyph raster keys"
    );
}

/// == cached panel keys (issues #117/#118) ==
/// One cached-path frame: notified views re-render, unnotified cached
/// subtrees replay their paint. `render` (the `render_frame` helper above)
/// refreshes the whole window and would rebuild every panel regardless of
/// the caches.
fn cached_frame(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
    });
}

fn controls_rebuilds(view: &Entity<StudioShell>, cx: &mut VisualTestContext) -> usize {
    view.read_with(cx, |shell, cx| {
        shell.graph_view.controls.read(cx).rebuild_count()
    })
}

/// Delivers a snapshot the way the service does — a fresh Arc behind a shell
/// notification — without a full-window refresh, which rebuilds every panel
/// regardless of the caches. The graph Arc is shared with the clone, so the
/// caller's change is the only `ControlsKey` input that moves. The seeded
/// service thread stays parked and nothing on this path polls it, so no
/// later publish overwrites what was delivered here.
fn publish_snapshot(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    change: impl FnOnce(&mut crate::service::AppSnapshot),
) {
    view.update(cx, |shell, cx| {
        let mut snapshot = (*shell.state.read(cx).snapshot).clone();
        change(&mut snapshot);
        shell
            .state
            .update(cx, |state, _| state.snapshot = Arc::new(snapshot));
        cx.notify();
    });
    cached_frame(cx);
}

/// The canvas world reads the node catalog for the cards' binding chips, so
/// a catalog-only republish (a device refresh with the graph untouched) must
/// rebuild the cached page on that notification alone — the value-equal graph
/// must not hold it back — and later key-neutral notifications must replay
/// the fresh paint.
#[gpui_kit::test]
fn graph_panel_rebuilds_on_a_catalog_only_republish(cx: &mut gpui_kit::TestAppContext) {
    use crate::service::DeviceRow;
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    cx.update(|window, cx| window.render_frame(cx));
    settle_panels(cx);
    // Absorb the first-notification rebuild the retained-frame bookkeeping
    // can spend after a full-window refresh, then read the settled baseline.
    view.update(cx, |_, cx| cx.notify());
    cached_frame(cx);
    let before = controls_rebuilds(&view, cx);

    publish_snapshot(&view, cx, |snapshot| {
        std::sync::Arc::make_mut(&mut snapshot.catalog)
            .outputs
            .push(DeviceRow {
                endpoint_id: "probe-speakers".into(),
                name: "Probe speakers".into(),
            });
    });
    assert_eq!(
        controls_rebuilds(&view, cx),
        before + 1,
        "a catalog-only publish must rebuild the graph page exactly once"
    );
    assert!(
        view.read_with(cx, |shell, cx| shell
            .state
            .read(cx)
            .snapshot
            .catalog
            .outputs
            .iter()
            .any(|row| row.endpoint_id == "probe-speakers")),
        "the probe row must be in the published catalog"
    );

    view.update(cx, |_, cx| cx.notify());
    cached_frame(cx);
    assert_eq!(
        controls_rebuilds(&view, cx),
        before + 1,
        "a notification without a publish must replay the cached page"
    );
    finish_service(runtime);
}

/// How many times the canvas world was actually re-projected. Separate from
/// the page's rebuild count: a camera change rebuilds the page over the same
/// world.
fn world_projections(view: &Entity<StudioShell>, cx: &mut VisualTestContext) -> usize {
    view.read_with(cx, |shell, _| shell.graph_view.world_builds)
}

/// The canvas world names a plugin's extra inputs by the library it was
/// projected against (`ui::ports::input_mark` reads the assigned plugin's
/// bus roles), so a library-only swap — a rescan that changed a descriptor
/// while the graph, its Arc included, stayed untouched — must rebuild the
/// page and re-project the world on that notification alone. Keyed without
/// the library, the canvas kept the old `SC` / `AUX` terms for as long as
/// the graph compared equal, while the matrix, the inspector and the mixer
/// read the new library on their own every render.
#[gpui_kit::test]
fn graph_panel_reprojects_the_world_on_a_library_only_swap(cx: &mut gpui_kit::TestAppContext) {
    use crate::service::test_support::{plugin_with_roles, role_library};
    use crate::ui::ports::InputMark;
    use moiren_plugins::spec::PluginBusRole;

    let (context, plugin) = plugin_with_roles(&[PluginBusRole::Sidechain]);
    let (view, cx, runtime) = test_shell_with(cx, context);
    cx.simulate_resize(size(px(1440.), px(900.)));
    cx.update(|window, cx| window.render_frame(cx));
    settle_panels(cx);
    view.update(cx, |_, cx| cx.notify());
    cached_frame(cx);
    let graph_before = view.read_with(cx, |shell, cx| {
        Arc::clone(&shell.state.read(cx).snapshot.graph)
    });
    let before = (controls_rebuilds(&view, cx), world_projections(&view, cx));

    // Before the swap the cached world names the declared sidechain bus `SC`.
    let world_before = view.read_with(cx, |shell, _| {
        shell
            .graph_view
            .world_cache
            .as_ref()
            .expect("the graph page holds a cached world")
            .world
            .clone()
    });
    let card_before = world_before
        .nodes
        .iter()
        .find(|card| card.node_id == Some(plugin))
        .expect("the plugin card is in the cached world");
    assert_eq!(
        card_before.input_ports[1].mark,
        InputMark::Sidechain,
        "the declared sidechain bus reads SC against the seeded library"
    );
    assert_eq!(card_before.input_ports[1].hint_text(), "SC");
    let sidechain_port = card_before.input_ports[1].id;

    let swapped = Arc::new(role_library(&[PluginBusRole::Aux]).0);
    publish_snapshot(&view, cx, |snapshot| {
        snapshot.plugins = Arc::clone(&swapped);
    });
    assert!(
        view.read_with(cx, |shell, cx| {
            let snapshot = &shell.state.read(cx).snapshot;
            Arc::ptr_eq(&snapshot.graph, &graph_before) && Arc::ptr_eq(&snapshot.plugins, &swapped)
        }),
        "the publish must swap the library alone: a fresh plugins Arc behind the same graph Arc"
    );
    assert_eq!(
        controls_rebuilds(&view, cx),
        before.0 + 1,
        "a library-only publish must rebuild the graph page exactly once"
    );
    assert_eq!(
        world_projections(&view, cx),
        before.1 + 1,
        "a library-only publish must re-project the canvas world exactly once"
    );

    // The re-projected world reads the same port — matched by port id, not
    // by position — against the new library: the bus is now reported `Aux`.
    let world_after = view.read_with(cx, |shell, _| {
        shell
            .graph_view
            .world_cache
            .as_ref()
            .expect("the re-projected world is cached")
            .world
            .clone()
    });
    let card_after = world_after
        .nodes
        .iter()
        .find(|card| card.node_id == Some(plugin))
        .expect("the plugin card is in the re-projected world");
    let port_after = card_after
        .input_ports
        .iter()
        .find(|port| port.id == sidechain_port)
        .expect("the same input port id survives the library-only swap");
    assert_eq!(
        port_after.mark,
        InputMark::Aux,
        "port {sidechain_port:?} (matched by id) reads the swapped library's Aux role"
    );
    assert_eq!(
        port_after.hint_text(),
        "AUX",
        "port {sidechain_port:?} (matched by id) presents the AUX term"
    );

    view.update(cx, |_, cx| cx.notify());
    cached_frame(cx);
    assert_eq!(
        controls_rebuilds(&view, cx),
        before.0 + 1,
        "a notification without a publish must replay the cached page"
    );
    assert_eq!(
        world_projections(&view, cx),
        before.1 + 1,
        "a replay must reuse the world projected against the new library"
    );
    finish_service(runtime);
}

/// A seeded plugin-library fixture for the inspector suites: one stereo
/// plugin with two factory presets, under a stable id both the picker rows
/// and the assignment key share.
fn preset_library_fixture_at(channels: u32) -> (crate::service::PluginLibrary, String) {
    use moiren_plugins::spec::{
        PluginBusLayout, PluginDescriptor, PluginFormat, PluginParameterSpec,
    };
    let descriptor = PluginDescriptor {
        format: PluginFormat::Clap,
        path: "/plugins/preset-fixture.clap".into(),
        id: "org.moiren.preset".into(),
        name: "Preset Fixture".into(),
        vendor: "Moiren".into(),
        version: "1.0".into(),
        input_channels: channels,
        output_channels: channels,
        is_synth: false,
        has_editor: false,
        categories: Vec::new(),
        buses: PluginBusLayout::default(),
    };
    let key = descriptor.stable_id();
    (
        crate::service::PluginLibrary::from_sandbox_report(
            moiren_plugins::sandbox::SandboxReport {
                descriptors: vec![moiren_plugins::sandbox::SandboxDescriptor {
                    descriptor,
                    parameters: vec![PluginParameterSpec {
                        id: 0,
                        name: "Gain".into(),
                        min: 0.0,
                        max: 1.0,
                        default: 0.25,
                        automatable: true,
                        stepped: false,
                    }],
                    latency_frames: 0,
                    presets: vec!["Flat".into(), "Loud".into()],
                }],
                failures: Vec::new(),
            },
        ),
        key,
    )
}

/// Convenience wrapper matching the preset picker's stereo fixture.
fn preset_library_fixture() -> (crate::service::PluginLibrary, String) {
    preset_library_fixture_at(2)
}

/// The preset picker's full loop over a real service: the seeded library's
/// factory presets render as inspector rows, a click persists the selection
/// through the BindPlugin chain, and Factory default clears it again.
#[gpui_kit::test]
fn plugin_inspector_preset_picker_selects_and_persists(cx: &mut gpui_kit::TestAppContext) {
    use moiren_core::graph::NodeKind;
    let (library, key) = preset_library_fixture();
    let mut context = crate::service::ServiceContext::default();
    context.replace_plugins(library);
    let (view, cx, runtime) = test_shell_with(cx, context);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));

    let id = add_node(&view, cx, NodeKind::Plugin);
    view.update(cx, |shell, cx| {
        shell.selection.node = Some(id);
        shell.chrome.inspector_open = true;
        cx.notify();
    });
    render(cx);

    // Assign the fixture plugin by clicking "Choose in browser" then double-clicking
    // the fixture row in the left Plugin Browser (replace mode).
    cx.update(|window, cx| window.click("plugin-choose-in-browser", cx));
    settle_panels(cx);
    cx.update(|window, cx| window.click("plugin-row-1", cx));
    cx.update(|window, cx| window.click("plugin-row-1", cx));
    let budget = Instant::now() + Duration::from_secs(3);
    wait_until(budget.saturating_duration_since(Instant::now()), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell
                .state
                .read(cx)
                .snapshot
                .graph
                .node(id)
                .unwrap()
                .plugin
                .as_ref()
                .is_some_and(|assignment| assignment.id == key)
        })
    });

    // The preset picker renders the scanned list; picking a row persists
    // the factory-program selection.
    render(cx);
    cx.update(|window, cx| window.click("preset-1", cx));
    wait_until(budget.saturating_duration_since(Instant::now()), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell
                .state
                .read(cx)
                .snapshot
                .graph
                .node(id)
                .unwrap()
                .plugin
                .as_ref()
                .and_then(|assignment| assignment.preset_program)
                == Some(1)
        })
    });
    cx.update(|window, _| assert!(window.find("preset-0").visible()));

    // Factory default clears the selection again.
    cx.update(|window, cx| window.click("preset-default", cx));
    wait_until(budget.saturating_duration_since(Instant::now()), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            let assignment = shell
                .state
                .read(cx)
                .snapshot
                .graph
                .node(id)
                .unwrap()
                .plugin
                .clone();
            assignment.is_some_and(|assignment| assignment.preset_program.is_none())
        })
    });
    finish_service(runtime);
}

/// The width-adaptation full loop over a real service: clicking a plugin
/// row whose bus width differs from the unwired node resizes the node in
/// the same edit, so the assignment lowers without the width fault.
#[gpui_kit::test]
fn plugin_picker_assignment_adapts_unwired_node_width(cx: &mut gpui_kit::TestAppContext) {
    use moiren_core::graph::NodeKind;
    let (library, key) = preset_library_fixture_at(6);
    let mut context = crate::service::ServiceContext::default();
    context.replace_plugins(library);
    let (view, cx, runtime) = test_shell_with(cx, context);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));

    let id = add_node(&view, cx, NodeKind::Plugin);
    view.update(cx, |shell, cx| {
        shell.selection.node = Some(id);
        shell.chrome.inspector_open = true;
        cx.notify();
    });
    render(cx);

    cx.update(|window, cx| window.click("plugin-choose-in-browser", cx));
    settle_panels(cx);
    cx.update(|window, cx| window.click("plugin-row-1", cx));
    cx.update(|window, cx| window.click("plugin-row-1", cx));
    let budget = Instant::now() + Duration::from_secs(3);
    wait_until(budget.saturating_duration_since(Instant::now()), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            let snapshot = &shell.state.read(cx).snapshot;
            snapshot
                .graph
                .node(id)
                .unwrap()
                .plugin
                .as_ref()
                .is_some_and(|assignment| assignment.id == key)
                && snapshot.graph.graph.get_node(id).unwrap().channels() == 6
        })
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn inspector_balance_rotates_relative_to_its_start_and_resets_to_center(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime) = test_shell(cx);
    let id = view.update(cx, |shell, cx| {
        let id = shell.state.read(cx).snapshot.graph.nodes[1].id;
        shell.selection.node = Some(id);
        shell.open_inspector();
        cx.notify();
        id
    });
    settle_panels(cx);
    let (dial, meter) = cx.update(|window, _| {
        (
            window
                .find(format!("inspector-balance-{id:?}-dial"))
                .bounds()
                .center(),
            window.find(format!("inspector-meter-{id:?}")).bounds(),
        )
    });
    assert!(meter.size.height > meter.size.width);
    let mods = Modifiers::default();
    cx.simulate_mouse_down(dial, MouseButton::Left, mods);
    cx.simulate_mouse_move(dial - point(px(0.), px(10.)), Some(MouseButton::Left), mods);
    render(cx);
    let end = dial - point(px(0.), px(45.));
    cx.simulate_mouse_move(end, Some(MouseButton::Left), mods);
    cx.simulate_mouse_up(end, MouseButton::Left, mods);
    wait_for_graph(&view, cx, |graph| {
        (graph.node(id).unwrap().mixer.balance - 0.5).abs() < 1e-6
    });
    cx.simulate_click(dial, mods);
    assert_eq!(
        view.read_with(cx, |shell, cx| shell
            .state
            .read(cx)
            .snapshot
            .graph
            .node(id)
            .unwrap()
            .mixer
            .balance),
        0.5
    );
    cx.simulate_event(gpui_kit::MouseDownEvent {
        position: dial,
        modifiers: mods,
        button: MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_mouse_up(dial, MouseButton::Left, mods);
    wait_for_graph(&view, cx, |graph| {
        graph.node(id).unwrap().mixer.balance == 0.
    });
    finish_service(runtime);
}

/// One wheel notch over a dial in the inspector. The knob is round, so it
/// reads vertical travel only; +1 line is one notch toward the sweep's top.
fn wheel_inspector_dial(dial: Point<Pixels>, lines: f32, cx: &mut VisualTestContext) {
    cx.simulate_mouse_move(dial, None, Modifiers::default());
    cx.simulate_event(ScrollWheelEvent {
        position: dial,
        delta: ScrollDelta::Lines(point(0., lines)),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
    });
}

/// Every stereo position in the inspector steps by the one shared stereo
/// step: a wheel notch on a Pan node's position dial, on its channel balance
/// dial and on a route's send pan dial each moves exactly
/// [`crate::ui::editors::PAN_STEP`]. All three read the same domain
/// declaration, so none of them can drift; a non-position dial's unchanged
/// 0.01 is pinned with the domain construction in the inspector-dials unit
/// tests, because a Pan node's inspector only holds stereo positions.
#[gpui_kit::test]
fn inspector_stereo_position_dials_step_the_shared_pan_step(cx: &mut gpui_kit::TestAppContext) {
    use crate::ui::editors::PAN_STEP;
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    let pan_node = add_node(&view, cx, moiren_core::graph::NodeKind::Pan);
    view.update(cx, |shell, cx| {
        shell.selection.node = Some(pan_node);
        shell.selection.route = None;
        shell.chrome.inspector_open = true;
        cx.notify();
    });
    settle_panels(cx);
    let dial = |cxf: &mut VisualTestContext, id: String| -> Point<Pixels> {
        cxf.update(|window, _| window.find(id).bounds().center())
    };
    // The Pan node's own position: one notch is 0.025 of the −1..=1 range.
    let position_dial = dial(cx, format!("inspector-node-pan-{pan_node:?}-dial"));
    wheel_inspector_dial(position_dial, 1., cx);
    wait_for_graph(&view, cx, |graph| graph.node(pan_node).unwrap().pan > 0.);
    let pan = view.update(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .node(pan_node)
            .unwrap()
            .pan
    });
    assert!(
        (pan - PAN_STEP).abs() < 1e-6,
        "a pan dial notch must step {PAN_STEP}, got {pan}"
    );
    wheel_inspector_dial(position_dial, -1., cx);
    wait_for_graph(&view, cx, |graph| graph.node(pan_node).unwrap().pan == 0.);
    // The fixed pan dial's neighbour is the node's channel balance, a stereo
    // position too: its domain is shared, so it moves by the same step.
    let balance_dial = dial(cx, format!("inspector-balance-{pan_node:?}-dial"));
    wheel_inspector_dial(balance_dial, 1., cx);
    wait_for_graph(&view, cx, |graph| {
        graph.node(pan_node).unwrap().mixer.balance > 0.
    });
    let balance = view.update(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .node(pan_node)
            .unwrap()
            .mixer
            .balance
    });
    assert!(
        (balance - PAN_STEP).abs() < 1e-6,
        "a balance dial notch must step {PAN_STEP}, got {balance}"
    );
    // A Pan node's bank holds no non-position dial (gain lives on the strip
    // fader, not a rotary), so the "a non-pan dial keeps its own 0.01" half
    // of the contract is pinned where the domain is built: the inspector-dial
    // unit tests wheel a gain domain and a curved time domain at 0.01.
    // A selected route's send pan dial is a stereo position too, through the
    // same domain declaration: one notch is the same 0.025.
    let (src_port, dst_port) = view.update(cx, |shell, cx| {
        let edge = &shell.state.read(cx).snapshot.graph.graph.edges()[0];
        (edge.src_port(), edge.dst_port())
    });
    view.update(cx, |shell, cx| {
        shell.selection.node = None;
        shell.selection.route = Some((src_port, dst_port));
        cx.notify();
    });
    settle_panels(cx);
    let send_pan_of = |view: &Entity<StudioShell>, cx: &mut VisualTestContext| -> f64 {
        view.update(cx, |shell, cx| {
            shell.state.read(cx).snapshot.graph.graph.edges()[0]
                .params()
                .pan
        })
    };
    let send_pan_dial = dial(cx, "route-balance-dial".into());
    wheel_inspector_dial(send_pan_dial, 1., cx);
    wait_for_graph(&view, cx, |graph| graph.graph.edges()[0].params().pan > 0.);
    assert!(
        (send_pan_of(&view, cx) - PAN_STEP).abs() < 1e-6,
        "a send pan dial notch must step {PAN_STEP}, got {}",
        send_pan_of(&view, cx)
    );
    finish_service(runtime);
}

/// The pan knob painted on a Pan node's graph card steps the same shared
/// stereo step as the inspector's pan dial: one wheel notch over the card's
/// dial is [`crate::ui::editors::PAN_STEP`], not the coarser step it had.
#[gpui_kit::test]
fn graph_card_pan_knob_wheels_the_shared_stereo_step(cx: &mut gpui_kit::TestAppContext) {
    use crate::ui::editors::PAN_STEP;
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    let pan_node = add_node(&view, cx, moiren_core::graph::NodeKind::Pan);
    // A flat camera keeps the card where the geometry test places it, and
    // the inspector stays shut so only the canvas paints knobs.
    view.update(cx, |shell, cx| {
        shell.selection.node = None;
        shell.chrome.inspector_open = false;
        shell.chrome.sidebar_open = false;
        shell.graph_view.camera = Camera {
            pan_x: 0.,
            pan_y: 0.,
            zoom: 1.,
            adjusted: true,
        };
        cx.notify();
    });
    settle_panels(cx);
    let frame = canvas_frame(&view, cx);
    let index = frame
        .world
        .nodes
        .iter()
        .position(|node| node.node_id == Some(pan_node))
        .expect("the new pan card is laid out");
    let control = frame.world.nodes[index].knobs[0].control;
    assert_eq!(
        control,
        crate::ui::pages::graph::graph_canvas::KnobControl::PanPosition
    );
    let dial = frame.nodes[index].knobs[0].dial;
    let dot = frame.bounds.origin
        + point(
            px(dial.origin.x + dial.size.width / 2.),
            px(dial.origin.y + dial.size.height / 2.),
        );
    // A three-line Windows wheel event is one notch, just like a single line.
    cx.simulate_mouse_move(dot, None, Modifiers::default());
    cx.simulate_event(ScrollWheelEvent {
        position: dot,
        delta: ScrollDelta::Lines(point(0., 3.)),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
    });
    wait_for_graph(&view, cx, |graph| graph.node(pan_node).unwrap().pan > 0.);
    let pan = view.update(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .node(pan_node)
            .unwrap()
            .pan
    });
    assert!(
        (pan - PAN_STEP).abs() < 1e-6,
        "a card pan knob notch must step {PAN_STEP}, got {pan}"
    );
    finish_service(runtime);
}

#[cfg(windows)]
#[gpui_kit::test]
fn virtual_input_rows_own_their_drag_fader_and_clip_gestures(cx: &mut gpui_kit::TestAppContext) {
    use super::graph_canvas_view::fader_clip_bounds;
    use super::virtual_apps::{RowControl, RowPress, row_axis};
    use crate::ui::shell::capture::virtual_inputs;

    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1024.), px(720.))));
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        shell.graph_view.camera = Camera {
            pan_x: 100.,
            pan_y: 60.,
            zoom: 0.8,
            adjusted: true,
        };
        shell.state.update(cx, |state, _| {
            state.snapshot =
                Arc::new(virtual_inputs::snapshot(state.snapshot.as_ref().clone(), false).unwrap());
        });
        let snapshot = &shell.state.read(cx).snapshot;
        let source = snapshot.graph.exports[0].binding.unwrap();
        let destination = snapshot.graph.exports[1].binding.unwrap();
        shell.graph_view.node_positions.insert(source, (20., 90.));
        shell
            .graph_view
            .node_positions
            .insert(destination, (20., 395.));
        for (index, node) in snapshot
            .graph
            .graph
            .nodes()
            .iter()
            .filter(|node| node.id() != source && node.id() != destination)
            .enumerate()
        {
            shell
                .graph_view
                .node_positions
                .insert(node.id(), (600., 90. + index as f32 * 130.));
        }
        cx.notify();
    });
    settle_panels(cx);
    render(cx);
    let frame = view.read_with(cx, |shell, _| shell.graph_view.canvas_frame.read().unwrap());
    let mut inputs = frame
        .world
        .nodes
        .iter()
        .zip(&frame.nodes)
        .filter(|(node, _)| node.vad_playback.is_some());
    let (source, layout) = inputs.next().unwrap();
    let (_, destination) = inputs.next().unwrap();
    let row = layout.application_row(source.application_rows.len(), 0, 0.);
    let handle = frame.window_rect(row.handle).center();
    let dial = frame.window_rect(row.fader);
    let clip = fader_clip_bounds(dial, row_axis(&frame, row, layout.scale), layout.scale).center();
    let drop = frame.window_rect(destination.header).center();
    let press = |cx: &mut VisualTestContext, position| {
        cx.simulate_mouse_move(position, None, Modifiers::default());
        cx.simulate_mouse_down(position, MouseButton::Left, Modifiers::default());
    };
    let up = |cx: &mut VisualTestContext, position| {
        cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());
    };
    press(cx, handle);
    cx.simulate_mouse_move(drop, Some(MouseButton::Left), Modifiers::default());
    view.read_with(cx, |shell, _| {
        assert_eq!(
            shell
                .graph_gestures
                .application
                .as_ref()
                .and_then(|gesture| gesture.lifted())
                .map(|lifted| lifted.device()),
            source.vad_playback
        );
        assert!(shell.graph_gestures.node_drag.is_none());
        assert!(shell.graph_gestures.pan_grab.is_none());
        assert!(shell.graph_gestures.connection_drag.is_none());
    });
    cx.simulate_keystrokes("escape");
    up(cx, drop);
    view.read_with(cx, |shell, cx| {
        assert!(shell.graph_gestures.application.is_none());
        assert!(!shell.state.read(cx).pending_request);
    });
    let fader_press = super::virtual_apps::press(&view);
    let axis = row_axis(&frame, row, layout.scale);
    let center = dial.center();
    let hit = frame.hit_test((f32::from(center.x), f32::from(center.y)));
    assert!(
        matches!(
            hit,
            Some(super::graph_canvas::HitTarget::Application {
                control: RowControl::Gain,
                ..
            })
        ),
        "hit {hit:?} at {center:?} in {row:?}"
    );
    cx.simulate_mouse_move(center, None, Modifiers::default());
    cx.update(|window, cx| {
        fader_press(
            RowPress {
                device: source.vad_playback.unwrap(),
                generation: source.application_generation.unwrap(),
                row: 0,
                control: RowControl::Gain,
                axis,
                grab: point(0., 0.),
            },
            window,
            cx,
        );
    });
    view.read_with(cx, |shell, _| {
        assert!(shell.graph_gestures.application.is_some());
        assert!(
            shell
                .graph_gestures
                .application
                .as_ref()
                .unwrap()
                .lifted()
                .is_none()
        );
        assert!(shell.graph_gestures.node_drag.is_none());
    });
    up(cx, dial.center());
    press(cx, clip);
    view.read_with(cx, |shell, _| {
        assert!(shell.graph_gestures.application.is_none());
        assert!(shell.graph_gestures.node_drag.is_none());
    });
    up(cx, clip);
    let stale_generation = source.application_generation.unwrap();
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            let snapshot = Arc::make_mut(&mut state.snapshot);
            let sessions = Arc::make_mut(snapshot.vad_sessions.as_mut().unwrap());
            let source = sessions.get_mut("Desktop audio").unwrap();
            source.generation += 1;
            source.rows.swap(0, 1);
        });
    });
    // A press that still carries the generation its row was painted at must
    // not start a gesture: the session it names is gone. The request is made
    // explicit here because the pointer path reads the last painted frame,
    // which any repaint before the press would have refreshed.
    cx.update(|window, cx| {
        super::virtual_apps::press(&view)(
            RowPress {
                device: source.vad_playback.unwrap(),
                generation: stale_generation,
                row: 0,
                control: RowControl::Handle,
                axis: row_axis(&frame, row, layout.scale),
                grab: point(0., 0.),
            },
            window,
            cx,
        );
    });
    view.read_with(cx, |shell, _| {
        assert!(shell.graph_gestures.application.is_none());
        assert!(shell.graph_gestures.node_drag.is_none());
    });
    render(cx);
    let before = view.read_with(cx, |shell, _| shell.graph_view.canvas_frame.read().unwrap());
    let source_index = before
        .world
        .nodes
        .iter()
        .position(|node| node.vad_playback == source.vad_playback)
        .unwrap();
    let before_layout = &before.nodes[source_index];
    let position = before
        .window_rect(before_layout.application_list())
        .center();
    cx.simulate_mouse_move(position, None, Modifiers::default());
    cx.simulate_event(ScrollWheelEvent {
        position,
        delta: ScrollDelta::Lines(point(0., -1.)),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
    });
    render(cx);
    let after = view.read_with(cx, |shell, _| shell.graph_view.canvas_frame.read().unwrap());
    assert!(after.scroll_for(&after.world.nodes[source_index]) > 0.);
    assert_eq!(after.camera, before.camera);
    assert_eq!(after.nodes[source_index].meter, before_layout.meter);
    assert_eq!(
        after.nodes[source_index].knobs[0].dial,
        before_layout.knobs[0].dial
    );

    let bar = format!("scrollbar-application-list-{}", source.id);
    let short_bar =
        format!("scrollbar-application-list-{}", before.world.nodes.iter()
        .find(|node| node.vad_playback.is_some() && node.vad_playback != source.vad_playback)
        .unwrap().id);
    let track = cx.update(|window, _| {
        assert!(
            window
                .try_find(gpui_kit::SharedString::from(short_bar))
                .is_none()
        );
        window.find(gpui_kit::SharedString::from(bar)).bounds()
    });
    // The wheel put the list at the bottom. Grab the lower part of the
    // thumb and move it to the top without touching the canvas or faders.
    let grab = point(track.center().x, track.bottom() - track.size.height / 4.);
    let release = point(grab.x, track.top());
    press(cx, grab);
    cx.simulate_mouse_move(release, Some(MouseButton::Left), Modifiers::default());
    up(cx, release);
    render(cx);
    let dragged = view.read_with(cx, |shell, _| shell.graph_view.canvas_frame.read().unwrap());
    assert_eq!(dragged.scroll_for(&dragged.world.nodes[source_index]), 0.);
    assert_eq!(dragged.camera, before.camera);
    finish_service(runtime);
}

/// Shell over the virtual-input fixture with `Desktop audio`'s first
/// `live_rows` rows' meters replaced by live meters; returns their
/// publishers in row order so the tests can drive the rows' audio. The
/// snapshot phase is pinned to Idle: the session is stopped, so these
/// rows' motion is the only frame source the shell has.
#[cfg(windows)]
fn virtual_input_shell(
    cx: &mut gpui_kit::TestAppContext,
    live_rows: usize,
) -> (
    Entity<StudioShell>,
    &mut gpui_kit::VisualTestContext,
    crate::service::ServiceRuntime,
    Vec<moiren_windows_audio::session_mixer::ApplicationPublisher>,
) {
    use crate::project::{MeterFalloff, PeakHold};
    use moiren_windows_audio::session_mixer::ApplicationMeter;

    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1024.), px(720.))));
    let mut publishers = Vec::new();
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        shell.graph_view.camera = Camera {
            pan_x: 100.,
            pan_y: 60.,
            zoom: 0.8,
            adjusted: true,
        };
        // Ballistics preferences are pinned: the developer's real
        // configuration must not shape these assertions.
        shell.preferences.values.meters.falloff = MeterFalloff::Fast;
        shell.preferences.values.meters.peak_hold = PeakHold::HalfSecond;
        shell.state.update(cx, |state, _| {
            let mut snapshot = crate::ui::shell::capture::virtual_inputs::snapshot(
                state.snapshot.as_ref().clone(),
                false,
            )
            .unwrap();
            snapshot.phase = crate::service::SessionPhase::Idle;
            let sessions = Arc::make_mut(snapshot.vad_sessions.as_mut().unwrap());
            let desktop = sessions.get_mut("Desktop audio").unwrap();
            for row in desktop.rows.iter_mut().take(live_rows) {
                let (meter, publisher) = ApplicationMeter::from_publisher();
                row.meter = Some(meter);
                publishers.push(publisher);
            }
            state.snapshot = Arc::new(snapshot);
        });
        let snapshot = &shell.state.read(cx).snapshot;
        let source = snapshot.graph.exports[0].binding.unwrap();
        let destination = snapshot.graph.exports[1].binding.unwrap();
        shell.graph_view.node_positions.insert(source, (20., 90.));
        shell
            .graph_view
            .node_positions
            .insert(destination, (20., 395.));
        for (index, node) in snapshot
            .graph
            .graph
            .nodes()
            .iter()
            .filter(|node| node.id() != source && node.id() != destination)
            .enumerate()
        {
            shell
                .graph_view
                .node_positions
                .insert(node.id(), (600., 90. + index as f32 * 130.));
        }
        cx.notify();
    });
    settle_panels(cx);
    render(cx);
    (view, cx, runtime, publishers)
}

/// Drives application-row pumps until the shell stops wanting frames.
#[cfg(windows)]
fn pump_until_application_rest(view: &Entity<StudioShell>, cx: &mut gpui_kit::VisualTestContext) {
    wait_until(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell.update_application_meters(cx);
        });
        // `MeterDisplay::poll` reads the real clock, so the decay and the
        // staleness migration advance by sleeping between pumps.
        std::thread::sleep(Duration::from_millis(16));
        !view.read_with(cx, |shell, cx| shell.frames_wanted(cx))
    });
}

#[cfg(windows)]
#[gpui_kit::test]
fn application_row_follows_the_shared_ballistics(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, publishers) = virtual_input_shell(cx, 1);
    let publisher = &publishers[0];
    // One audible window: the first window a ballistics set ever sees snaps
    // every layer, so the pump that reads it shows bar and marker at the
    // peak, exactly as a node meter's first window does.
    publisher.publish([(0.8, 0.5); 2], 480);
    view.update(cx, |shell, cx| {
        shell.update_application_meters(cx);
    });
    view.read_with(cx, |shell, _| {
        let view = shell.metering.application_views[0].1;
        let levels = view
            .levels
            .expect("the live row shows its first window's readings");
        assert!(
            (levels[0].bar - 0.8).abs() < 0.001,
            "the first window snaps the bar: {}",
            levels[0].bar
        );
        assert!(
            (levels[0].marker - 0.8).abs() < 0.001,
            "the first window snaps the marker: {}",
            levels[0].marker
        );
    });
    // One silent window, twenty real milliseconds, one more pump: the bar
    // has started falling at the falloff preference while the marker is
    // still inside its hold — the shared ballistics, not a static echo of
    // the raw reading.
    publisher.publish([(0., 0.); 2], 480);
    std::thread::sleep(Duration::from_millis(20));
    view.update(cx, |shell, cx| {
        shell.update_application_meters(cx);
    });
    view.read_with(cx, |shell, _| {
        let view = shell.metering.application_views[0].1;
        let levels = view.levels.expect("the live row keeps its readings");
        assert!(levels[0].bar < 0.8, "the bar decays: {}", levels[0].bar);
        assert!(
            (levels[0].marker - 0.8).abs() < 0.001,
            "the marker still holds the peak: {}",
            levels[0].marker
        );
    });
    finish_service(runtime);
}

#[cfg(windows)]
#[gpui_kit::test]
fn application_rows_rest_and_stop_frames(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, publishers) = virtual_input_shell(cx, 1);
    let publisher = &publishers[0];
    // One audible window arms the loop (the session is idle, so the
    // application rows' motion is the only frame source there is).
    publisher.publish([(0.5, 0.1); 2], 480);
    view.update(cx, |shell, cx| {
        shell.update_application_meters(cx);
        assert!(
            shell.frames_wanted(cx),
            "a moving application row arms the frame loop"
        );
    });
    // The stream stops publishing: once the last window goes stale the row
    // rests and the frames stop with it.
    pump_until_application_rest(&view, cx);
    // And one fresh window re-arms the loop again.
    publisher.publish([(0.5, 0.1); 2], 480);
    view.update(cx, |shell, cx| {
        shell.update_application_meters(cx);
        assert!(
            shell.frames_wanted(cx),
            "a fresh window re-arms the frame loop"
        );
    });
    finish_service(runtime);
}

#[cfg(windows)]
#[gpui_kit::test]
fn a_stopped_session_keeps_application_frames_armed(cx: &mut gpui_kit::TestAppContext) {
    use crate::service::SessionPhase;

    // The helper pins the snapshot phase to Idle: `frames_eligible` is
    // false and the engine-side `meters_in_motion` demand is gated behind
    // it, so this pin is exactly the stage's claim that application frames
    // do not depend on the session phase.
    let (view, cx, runtime, publishers) = virtual_input_shell(cx, 1);
    publishers[0].publish([(0.6, 0.3); 2], 480);
    view.update(cx, |shell, cx| {
        assert_eq!(
            shell.state.read(cx).snapshot.phase,
            SessionPhase::Idle,
            "the fixture session is stopped"
        );
        shell.update_application_meters(cx);
        assert!(
            shell.frames_wanted(cx),
            "application audio keeps frames armed while the session is stopped"
        );
    });
    finish_service(runtime);
}

#[cfg(windows)]
#[gpui_kit::test]
fn silent_application_windows_do_not_notify(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, publishers) = virtual_input_shell(cx, 1);
    let publisher = &publishers[0];
    // Audible once, then the stream stops publishing: the row decays, goes
    // stale, and rests on `—`. That clean state is what published silence
    // must not move.
    publisher.publish([(0.5, 0.1); 2], 480);
    view.update(cx, |shell, cx| {
        shell.update_application_meters(cx);
    });
    pump_until_application_rest(&view, cx);
    // The first silent window moves the row from `—` to its zero bars — a
    // real visible change, notified once. Everything after it moves
    // nothing: silence keeps publishing, and a published silence never
    // repaints an at-rest row.
    publisher.publish([(0., 0.); 2], 480);
    let first = view.update(cx, |shell, cx| shell.update_application_meters(cx));
    publisher.publish([(0., 0.); 2], 480);
    let second = view.update(cx, |shell, cx| shell.update_application_meters(cx));
    publisher.publish([(0., 0.); 2], 480);
    let third = view.update(cx, |shell, cx| shell.update_application_meters(cx));
    assert!(
        first,
        "the stale-to-zero transition is a visible change and notifies"
    );
    assert!(
        !second && !third,
        "silent windows after the first move nothing ({second}, {third})"
    );
    finish_service(runtime);
}

#[cfg(windows)]
#[gpui_kit::test]
fn a_scrolled_out_row_keeps_its_clip_and_drops_its_frames(cx: &mut gpui_kit::TestAppContext) {
    use crate::service::{VadApplicationMoveResult, VadApplicationMoveStatus};
    use moiren_engine::node::VirtualEndpointId;

    let (view, cx, runtime, publishers) = virtual_input_shell(cx, 2);
    let (clipping, playing) = (&publishers[0], &publishers[1]);
    // Row 0 clips and plays; row 1 plays. Both are live and moving.
    clipping.publish([(1.2, 0.5); 2], 480);
    playing.publish([(0.6, 0.3); 2], 480);
    view.update(cx, |shell, cx| {
        shell.update_application_meters(cx);
        assert!(shell.frames_wanted(cx));
    });
    let row_ids = view.read_with(cx, |shell, _| {
        shell
            .metering
            .application_views
            .iter()
            .take(2)
            .map(|(id, _)| *id)
            .collect::<Vec<_>>()
    });
    // Take row 0 out of the painted set the way a scroll-out presents to
    // the pump: the session row stays in the snapshot, but the card's
    // application rows no longer include it (inactive + an applied move,
    // which is exactly `visible_rows`' hiding rule).
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            let snapshot = Arc::make_mut(&mut state.snapshot);
            let sessions = Arc::make_mut(snapshot.vad_sessions.as_mut().unwrap());
            let desktop = sessions.get_mut("Desktop audio").unwrap();
            desktop.rows[0].active = false;
            let moves = Arc::make_mut(&mut snapshot.vad_application_moves);
            moves.insert(
                (VirtualEndpointId::from_bytes([1; 16]), "browser".to_owned()),
                VadApplicationMoveResult {
                    target: VirtualEndpointId::from_bytes([2; 16]),
                    status: VadApplicationMoveStatus::Applied,
                },
            );
        });
    });
    render(cx);
    // The remaining live row goes silent and rests; the loop must stop.
    pump_until_application_rest(&view, cx);
    // Fresh audio on the scrolled-out row changes nothing the pump paints:
    // it is not read, so it cannot arm frames, and its display state
    // freezes rather than clearing — its clip lamp keeps burning.
    clipping.publish([(0.5, 0.2); 2], 480);
    let changed = view.update(cx, |shell, cx| shell.update_application_meters(cx));
    view.read_with(cx, |shell, cx| {
        assert!(
            !shell.frames_wanted(cx),
            "a scrolled-out row must not pin frames"
        );
        assert!(
            !changed,
            "a scrolled-out row's fresh window must not notify: {changed}"
        );
        let entry = shell
            .metering
            .application_displays
            .get(&row_ids[0])
            .expect("the scrolled-out row keeps its display state");
        assert!(
            entry.clips.clips().first().copied().unwrap_or(false),
            "the clip lamp survives the scroll-out"
        );
        assert!(
            entry.display.levels().is_some(),
            "the scrolled-out row's readings freeze instead of clearing"
        );
    });
    finish_service(runtime);
}

#[cfg(windows)]
#[gpui_kit::test]
fn application_drag_lifts_the_row_at_its_grab_offset(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, _) = virtual_input_shell(cx, 0);
    let frame = view.read_with(cx, |shell, _| shell.graph_view.canvas_frame.read().unwrap());
    let (source, layout) = frame
        .world
        .nodes
        .iter()
        .zip(&frame.nodes)
        .find(|(node, _)| node.vad_playback.is_some())
        .unwrap();
    let source_device = source.vad_playback.unwrap();
    let destination = frame
        .world
        .nodes
        .iter()
        .zip(&frame.nodes)
        .find(|(node, _)| {
            node.vad_playback
                .is_some_and(|device| device != source_device)
        })
        .unwrap()
        .1;
    let row = layout.application_row(source.application_rows.len(), 0, 0.);
    let row_origin = frame.window_rect(row.bounds).origin;
    let handle = frame.window_rect(row.handle).center();
    // The press sits half a handle in from the row's left edge and exactly
    // on its vertical center: the lifted row must keep that point under
    // the pointer.
    let expected_grab = point(
        f32::from(handle.x - row_origin.x),
        f32::from(handle.y - row_origin.y),
    );
    let drop = frame.window_rect(destination.header).center();
    let press = |cx: &mut VisualTestContext, position| {
        cx.simulate_mouse_move(position, None, Modifiers::default());
        cx.simulate_mouse_down(position, MouseButton::Left, Modifiers::default());
    };
    let up = |cx: &mut VisualTestContext, position| {
        cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());
    };
    press(cx, handle);
    // One pixel along: the gesture exists but the row has not lifted.
    cx.simulate_mouse_move(
        point(handle.x + px(1.), handle.y),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    view.read_with(cx, |shell, _| {
        let gesture = shell
            .graph_gestures
            .application
            .as_ref()
            .expect("the handle holds a gesture");
        assert!(
            gesture.lifted().is_none(),
            "a sub-threshold move keeps the row in place"
        );
    });
    cx.simulate_mouse_move(drop, Some(MouseButton::Left), Modifiers::default());
    view.read_with(cx, |shell, cx| {
        let lifted = shell
            .graph_gestures
            .application
            .as_ref()
            .and_then(|gesture| gesture.lifted())
            .expect("the row lifted past the threshold");
        assert_eq!(lifted.device(), source_device);
        assert_eq!(lifted.row(), source.application_rows[0]);
        assert!(lifted.is_for(
            source_device,
            source.application_generation.unwrap(),
            "browser"
        ));
        assert_eq!(lifted.generation(), source.application_generation.unwrap());
        assert!((lifted.grab().x - expected_grab.x).abs() < 0.01);
        assert!((lifted.grab().y - expected_grab.y).abs() < 0.01);
        assert!(!shell.state.read(cx).pending_request);
    });
    cx.simulate_keystrokes("escape");
    up(cx, drop);
    view.read_with(cx, |shell, cx| {
        assert!(shell.graph_gestures.application.is_none());
        assert!(!shell.state.read(cx).pending_request);
    });
    // The hint names where a release lands, and only a real target counts.
    assert_eq!(
        super::virtual_apps::drop_hint(Some("Voice chat"), true),
        super::virtual_apps::DropHint::MoveTo("Voice chat")
    );
    assert_eq!(
        super::virtual_apps::drop_hint(None, true),
        super::virtual_apps::DropHint::PutBack
    );
    assert_eq!(
        super::virtual_apps::drop_hint(None, false),
        super::virtual_apps::DropHint::MoveElsewhere
    );
    finish_service(runtime);
}

/// The icon press toggles the row's Windows session mute through the same
/// write channel as the volume: the first press mutes, and once the readback
/// says muted the next press unmutes. The ledger asserts what the press
/// actually sent; the greyed icon follows that same readback.
#[cfg(windows)]
#[gpui_kit::test]
fn application_icon_press_sends_a_mute_and_a_second_press_unmutes(
    cx: &mut gpui_kit::TestAppContext,
) {
    use crate::service::{AppRequest, VadApplicationValue, VadApplicationWrite};

    let (view, cx, runtime, _) = virtual_input_shell(cx, 0);
    let frame = view.read_with(cx, |shell, _| shell.graph_view.canvas_frame.read().unwrap());
    let (source, layout) = frame
        .world
        .nodes
        .iter()
        .zip(&frame.nodes)
        .find(|(node, _)| node.vad_playback.is_some())
        .unwrap();
    let row = layout.application_row(source.application_rows.len(), 0, 0.);
    let icon = frame.window_rect(row.icon).center();
    let press = |cx: &mut VisualTestContext, position| {
        cx.simulate_mouse_move(position, None, Modifiers::default());
        cx.simulate_mouse_down(position, MouseButton::Left, Modifiers::default());
    };
    let up = |cx: &mut VisualTestContext, position| {
        cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());
    };
    press(cx, icon);
    up(cx, icon);
    let first = view.update(cx, |shell, cx| {
        shell.state.read(cx).dispatched.last().cloned()
    });
    assert!(
        matches!(
            first,
            Some(AppRequest::WriteVadApplication(VadApplicationWrite {
                value: VadApplicationValue::Mute(true),
                ..
            }))
        ),
        "the icon press sends a mute: {first:?}"
    );
    // Windows answers: the row's readback now says muted, which is both what
    // greys the icon and what makes the next press a request to unmute.
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            let snapshot = Arc::make_mut(&mut state.snapshot);
            let sessions = Arc::make_mut(snapshot.vad_sessions.as_mut().unwrap());
            sessions.get_mut("Desktop audio").unwrap().rows[0].muted = true;
        });
    });
    press(cx, icon);
    up(cx, icon);
    let second = view.update(cx, |shell, cx| {
        shell.state.read(cx).dispatched.last().cloned()
    });
    assert!(
        matches!(
            second,
            Some(AppRequest::WriteVadApplication(VadApplicationWrite {
                value: VadApplicationValue::Mute(false),
                ..
            }))
        ),
        "a second press unmutes: {second:?}"
    );
    finish_service(runtime);
}

#[gpui_kit::test]
fn port_click_selects_port_and_owner_without_mutating_topology(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    settle_panels(cx);

    let (edge_before, src_node, src_port, dst_node, dst_port) = view.read_with(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        let edge = &graph.edges()[0];
        (
            graph.edges().len(),
            edge.src(),
            edge.src_port(),
            edge.dst(),
            edge.dst_port(),
        )
    });
    let frame = canvas_frame(&view, cx);
    let src_idx = frame
        .world
        .nodes
        .iter()
        .position(|n| n.node_id == Some(src_node))
        .unwrap();
    let dst_idx = frame
        .world
        .nodes
        .iter()
        .position(|n| n.node_id == Some(dst_node))
        .unwrap();
    let src_pt = frame.bounds.origin
        + point(
            px(frame.nodes[src_idx].outputs[0].0),
            px(frame.nodes[src_idx].outputs[0].1),
        );
    let dst_pt = frame.bounds.origin
        + point(
            px(frame.nodes[dst_idx].inputs[0].0),
            px(frame.nodes[dst_idx].inputs[0].1),
        );

    // Clicking an output port selects the port and its owner without mutating topology.
    cx.simulate_mouse_down(src_pt, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(src_pt, MouseButton::Left, Modifiers::default());
    render(cx);
    view.read_with(cx, |shell, cx| {
        assert_eq!(shell.selection.node, Some(src_node));
        assert_eq!(shell.selection.port, Some(src_port));
        assert_eq!(
            shell.state.read(cx).snapshot.graph.graph.edges().len(),
            edge_before
        );
        assert!(!shell.chrome.inspector_open);
    });

    // Clicking an occupied input port selects it instead of disconnecting the edge.
    cx.simulate_mouse_down(dst_pt, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(dst_pt, MouseButton::Left, Modifiers::default());
    render(cx);
    view.read_with(cx, |shell, cx| {
        assert_eq!(shell.selection.node, Some(dst_node));
        assert_eq!(shell.selection.port, Some(dst_port));
        assert_eq!(
            shell.state.read(cx).snapshot.graph.graph.edges().len(),
            edge_before
        );
    });

    // A second click within the double-click window opens the inspector.
    cx.simulate_mouse_down(dst_pt, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(dst_pt, MouseButton::Left, Modifiers::default());
    settle_panels(cx);
    view.read_with(cx, |shell, _| {
        assert!(shell.chrome.inspector_open);
    });

    // Clicking a port row in the inspector switches the selected port.
    let dst_out_port = view.read_with(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .graph
            .get_node(dst_node)
            .unwrap()
            .outputs()
            .first()
            .map(|p| p.id())
    });
    if let Some(out_port) = dst_out_port {
        let row_id = gpui_kit::SharedString::from(format!("inspector-port-{out_port:?}"));
        cx.update(|window, cx| window.click(row_id, cx));
        render(cx);
        view.read_with(cx, |shell, _| {
            assert_eq!(shell.selection.port, Some(out_port));
        });
    }

    finish_service(runtime);
}
