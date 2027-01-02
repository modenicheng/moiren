use super::*;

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
        wait_for_graph(&view, cx, |graph| graph.graph.edges().is_empty());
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
    use moiren_core::graph::NodeKind;
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    let gain = add_node(&view, cx, NodeKind::Gain);
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    settle_panels(cx);
    // The default graph wires source -> sink; sink's input is occupied by
    // source. Dragging an added gain's output onto it must reroute sink's
    // input in one step instead of faulting (design 18 A1).
    let frame = canvas_frame(&view, cx);
    let (gain_output, sink, sink_input) = view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        let sink = graph
            .nodes()
            .iter()
            .find(|node| node.kind() == NodeKind::Sink)
            .unwrap();
        let gain_node = graph.get_node(gain).unwrap();
        (
            gain_node.outputs()[0].id(),
            sink.id(),
            sink.inputs()[0].id(),
        )
    });
    let gain_index = frame
        .world
        .nodes
        .iter()
        .position(|node| node.node_id == Some(gain))
        .unwrap();
    let sink_index = frame
        .world
        .nodes
        .iter()
        .position(|node| node.node_id == Some(sink))
        .unwrap();
    let position = |anchor: (f32, f32)| frame.bounds.origin + point(px(anchor.0), px(anchor.1));
    let from = position(frame.nodes[gain_index].outputs[0]);
    let to = position(frame.nodes[sink_index].inputs[0]);
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::default());
    render(cx);
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
    wait_for_graph(&view, cx, |graph| {
        graph
            .graph
            .edges()
            .iter()
            .any(|edge| edge.src_port() == gain_output && edge.dst_port() == sink_input)
    });
    view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        assert_eq!(graph.edges().len(), 1);
        assert!(
            !graph
                .edges()
                .iter()
                .any(|edge| edge.dst_port() == sink_input && edge.src_port() != gain_output)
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
    let feeder_a = add_node(&view, cx, NodeKind::Gain);
    let feeder_b = add_node(&view, cx, NodeKind::Gain);
    let source = view.read_with(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == NodeKind::Source)
            .unwrap()
            .id()
    });
    let feeders = [source, feeder_a, feeder_b];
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
    let node_index = |frame: &CanvasFrame, id| {
        frame
            .world
            .nodes
            .iter()
            .position(|node| node.node_id == Some(id))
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
    for (index, &feeder) in feeders[..2].iter().enumerate() {
        let frame = canvas_frame(&view, cx);
        let card = frame.nodes[node_index(&frame, bus)].card;
        let anchor = frame.nodes[node_index(&frame, feeder)].outputs[0];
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
    let bus_index = node_index(&frame, bus);
    let replacement_index = node_index(&frame, feeders[2]);
    let first = frame.world.nodes[bus_index].input_ports[0].id;
    let second = frame.world.nodes[bus_index].input_ports[1].id;
    let replacement = frame.world.nodes[replacement_index].output_ports[0].id;
    let window = |anchor: (f32, f32)| frame.bounds.origin + point(px(anchor.0), px(anchor.1));
    let target = window(frame.nodes[bus_index].inputs[0]);
    drag(
        cx,
        window(frame.nodes[replacement_index].outputs[0]),
        target,
    );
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
    assert_eq!(
        frame.world.nodes[node_index(&frame, bus)].input_ports[0].id,
        second
    );
    finish_service(runtime);
}

#[gpui_kit::test]
fn graph_connection_drop_on_node_body_connects(cx: &mut gpui_kit::TestAppContext) {
    use moiren_core::graph::NodeKind;
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    let gain = add_node(&view, cx, NodeKind::Gain);
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    settle_panels(cx);
    // Dragging an added gain's output and releasing over the middle of sink's
    // card must resolve to sink's input and displace the source -> sink edge,
    // no port-dot precision required (design 18 A2).
    let frame = canvas_frame(&view, cx);
    let (gain_output, sink, sink_input) = view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        let sink = graph
            .nodes()
            .iter()
            .find(|node| node.kind() == NodeKind::Sink)
            .unwrap();
        let gain_node = graph.get_node(gain).unwrap();
        (
            gain_node.outputs()[0].id(),
            sink.id(),
            sink.inputs()[0].id(),
        )
    });
    let gain_index = frame
        .world
        .nodes
        .iter()
        .position(|node| node.node_id == Some(gain))
        .unwrap();
    let sink_index = frame
        .world
        .nodes
        .iter()
        .position(|node| node.node_id == Some(sink))
        .unwrap();
    let gain_anchor = frame.nodes[gain_index].outputs[0];
    let sink_card = frame.nodes[sink_index].card;
    let from = frame.bounds.origin + point(px(gain_anchor.0), px(gain_anchor.1));
    let body = frame.bounds.origin
        + point(
            px(sink_card.origin.x + sink_card.size.width / 2.),
            px(sink_card.origin.y + sink_card.size.height / 3.),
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
            .any(|edge| edge.src_port() == gain_output && edge.dst_port() == sink_input)
    });
    view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        assert_eq!(graph.edges().len(), 1);
        assert!(
            graph
                .edges()
                .iter()
                .all(|edge| edge.dst_port() != sink_input || edge.src_port() == gain_output)
        );
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn graph_connection_cycle_drop_on_node_body_is_rejected(cx: &mut gpui_kit::TestAppContext) {
    use crate::service::{AppRequest, GraphEdit};
    use moiren_core::graph::NodeKind;
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    let first = add_node(&view, cx, NodeKind::Gain);
    let second = add_node(&view, cx, NodeKind::Gain);
    view.update(cx, |shell, cx| {
        let (source, destination) = {
            let graph = &shell.state.read(cx).snapshot.graph.graph;
            (
                graph.get_node(first).unwrap().outputs()[0].id(),
                graph.get_node(second).unwrap().inputs()[0].id(),
            )
        };
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::EditGraph(GraphEdit::Connect {
                source,
                destination,
            }));
        });
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    wait_for_graph(&view, cx, |graph| graph.graph.edges().len() == 2);
    settle_panels(cx);
    // Second's output into first's body closes second -> first -> second; the
    // hover verdict is Cycles and the release must not dispatch anything.
    let frame = canvas_frame(&view, cx);
    let first_index = frame
        .world
        .nodes
        .iter()
        .position(|node| node.node_id == Some(first))
        .unwrap();
    let second_index = frame
        .world
        .nodes
        .iter()
        .position(|node| node.node_id == Some(second))
        .unwrap();
    let second_anchor = frame.nodes[second_index].outputs[0];
    let first_card = frame.nodes[first_index].card;
    let from = frame.bounds.origin + point(px(second_anchor.0), px(second_anchor.1));
    let body = frame.bounds.origin
        + point(
            px(first_card.origin.x + first_card.size.width / 2.),
            px(first_card.origin.y + first_card.size.height / 3.),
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
        assert_eq!(shell.state.read(cx).snapshot.graph.graph.edges().len(), 2);
    });
    finish_service(runtime);
}

/// Undo outranks a live canvas gesture (audit SD-7; the 11-03 audit's
/// leftover that undo only cancelled sliders, never `connection_drag`). A
/// wire dragged off gain's output and held over its own body would close a
/// self-loop, so its release dispatches nothing on its own — which makes it
/// the clean probe for "the step took the gesture away": after the journal
/// step the drag is gone, the release finds nothing to commit, and the undone
/// topology is exactly the step's.
#[gpui_kit::test]
fn undo_during_a_connection_drag_cancels_the_gesture(cx: &mut gpui_kit::TestAppContext) {
    use crate::service::{AppRequest, GraphEdit};
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    let gain = add_node(&view, cx, moiren_core::graph::NodeKind::Gain);
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    settle_panels(cx);
    // A journaled edit gives the undo something to step back to: a freshly
    // added gain starts at unity (1.0), so 0.5 is a visible step.
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::EditGraph(GraphEdit::SetGain {
                node: gain,
                gain: 0.5,
            }))
        });
    });
    wait_for_graph(&view, cx, |graph| {
        graph.node(gain).is_some_and(|node| node.gain == 0.5)
    });
    let frame = canvas_frame(&view, cx);
    let gain_index = frame
        .world
        .nodes
        .iter()
        .position(|node| node.node_id == Some(gain))
        .unwrap();
    let gain_anchor = frame.nodes[gain_index].outputs[0];
    let gain_card = frame.nodes[gain_index].card;
    let from = frame.bounds.origin + point(px(gain_anchor.0), px(gain_anchor.1));
    let body = frame.bounds.origin
        + point(
            px(gain_card.origin.x + gain_card.size.width / 2.),
            px(gain_card.origin.y + gain_card.size.height / 3.),
        );
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(body, Some(MouseButton::Left), Modifiers::default());
    render(cx);
    view.update(cx, |shell, cx| {
        assert!(shell.graph_gestures.connection_drag.is_some());
        assert!(
            shell.state.read(cx).snapshot.graph.can_undo,
            "the journaled edit must be undoable"
        );
    });
    // Undo while the wire is still held: the journal step is invoked
    // directly, the keystroke routing is covered by the window-level tests.
    cx.update(|window, cx| {
        view.update(cx, |shell, cx| shell.undo_redo_graph(false, window, cx));
    });
    wait_for_graph(&view, cx, |graph| {
        graph.node(gain).is_some_and(|node| node.gain == 1.)
    });
    view.update(cx, |shell, _| {
        assert!(
            shell.graph_gestures.connection_drag.is_none(),
            "undo must cancel the in-flight connection drag"
        );
    });
    // The cancelled gesture's release must not dispatch anything.
    cx.simulate_mouse_up(body, MouseButton::Left, Modifiers::default());
    render(cx);
    view.update(cx, |shell, cx| {
        assert!(!shell.state.read(cx).pending_request);
        assert_eq!(shell.state.read(cx).snapshot.graph.graph.edges().len(), 1);
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn graph_fader_wheel_track_click_grab_and_reset_leave_camera_unchanged(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    let gain_node = add_node(&view, cx, moiren_core::graph::NodeKind::Gain);
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(crate::service::AppRequest::EditGraph(
                crate::service::GraphEdit::SetGain {
                    node: gain_node,
                    gain: 0.,
                },
            ))
        });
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
    wait_for_graph(&view, cx, |graph| {
        graph.node(gain_node).is_some_and(|entry| entry.gain == 0.)
    });
    settle_panels(cx);
    let before = canvas_frame(&view, cx);
    use crate::ui::pages::graph::graph_canvas::{FaderAxis, KnobControl};

    let gain_index = before
        .world
        .nodes
        .iter()
        .position(|node| node.node_id == Some(gain_node))
        .unwrap();
    // Start the gain fader at digital zero so wheel-up tests stepping off -inf.
    let dial = before.nodes[gain_index].knobs[0].dial;
    let dial_center = before.bounds.origin
        + point(
            px(dial.origin.x + dial.size.width / 2.),
            px(dial.origin.y + dial.size.height / 2.),
        );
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
        before.world.nodes[gain_index].knobs.len(),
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
        before.nodes[gain_index].scale,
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
    wait_for_graph(&view, cx, |graph| graph.nodes.len() == 1);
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
        assert_eq!(shell.state.read(cx).snapshot.graph.nodes.len(), 2);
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
        assert_eq!(shell.state.read(cx).snapshot.graph.nodes.len(), 2);
        assert!(shell.selection.node.is_some());
        assert_eq!(
            shell.inspector.read(cx).node_name.read(cx).value().as_str(),
            ""
        );
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn graph_port_drag_cancel_and_invalid_targets_preserve_topology(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    let gain = add_node(&view, cx, moiren_core::graph::NodeKind::Gain);
    let frame = canvas_frame(&view, cx);
    let source_index = frame
        .world
        .nodes
        .iter()
        .position(|node| !node.output_ports.is_empty() && node.node_id != Some(gain))
        .unwrap();
    let gain_index = frame
        .world
        .nodes
        .iter()
        .position(|node| node.node_id == Some(gain))
        .unwrap();
    let position = |anchor: (f32, f32)| frame.bounds.origin + point(px(anchor.0), px(anchor.1));
    let output = position(frame.nodes[source_index].outputs[0]);
    let other_output = position(frame.nodes[gain_index].outputs[0]);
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
            assert_eq!(shell.state.read(cx).snapshot.graph.graph.edges().len(), 1);
        });
    }
    cx.simulate_mouse_down(output, MouseButton::Left, Modifiers::default());
    render(cx);
    cx.simulate_keystrokes("escape");
    cx.simulate_mouse_up(
        position(frame.nodes[gain_index].inputs[0]),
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
    wait_for_graph(&view, cx, |graph| graph.graph.edges().is_empty());
    view.update(cx, |shell, cx| {
        assert_eq!(shell.state.read(cx).snapshot.graph.nodes.len(), 2);
        assert!(shell.selection.route.is_none());
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn graph_dragging_an_occupied_input_picks_the_wire_up_to_move_drop_or_restore_it(
    cx: &mut gpui_kit::TestAppContext,
) {
    use crate::service::{AppRequest, GraphEdit};
    use crate::ui::pages::graph::graph_canvas::PortDirection;
    use moiren_core::graph::NodeKind;
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    let gain_id = add_node(&view, cx, NodeKind::Gain);
    let (source, gain, sink) = view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        let info = |id: moiren_core::graph::NodeId| {
            let node = graph.get_node(id).unwrap();
            (
                node.id(),
                node.inputs().first().map(|port| port.id()),
                node.outputs().first().map(|port| port.id()),
            )
        };
        let source_id = graph
            .nodes()
            .iter()
            .find(|node| node.kind() == NodeKind::Source)
            .unwrap()
            .id();
        let sink_id = graph
            .nodes()
            .iter()
            .find(|node| node.kind() == NodeKind::Sink)
            .unwrap()
            .id();
        (info(source_id), info(gain_id), info(sink_id))
    });
    // Wire source -> gain -> sink (displacing the default source -> sink).
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::EditGraph(GraphEdit::Connect {
                source: source.2.unwrap(),
                destination: gain.1.unwrap(),
            }));
            state.dispatch(AppRequest::EditGraph(GraphEdit::ConnectReplacing {
                source: gain.2.unwrap(),
                destination: sink.1.unwrap(),
            }));
        });
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    wait_for_graph(&view, cx, |graph| {
        graph.graph.edges().len() == 2
            && graph
                .graph
                .edges()
                .iter()
                .any(|edge| edge.src() == source.0 && edge.dst() == gain.0)
            && graph
                .graph
                .edges()
                .iter()
                .any(|edge| edge.src() == gain.0 && edge.dst() == sink.0)
    });
    settle_panels(cx);
    let index_of = |frame: &CanvasFrame, id: moiren_core::graph::NodeId| {
        frame
            .world
            .nodes
            .iter()
            .position(|node| node.node_id == Some(id))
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
    // paints that wire. Dropping on sink reroutes it there, displacing
    // gain -> sink, in one edit.
    let frame = canvas_frame(&view, cx);
    let gain_input = position(&frame, frame.nodes[index_of(&frame, gain.0)].inputs[0]);
    let sink_input = position(&frame, frame.nodes[index_of(&frame, sink.0)].inputs[0]);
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
    cx.simulate_mouse_move(sink_input, Some(MouseButton::Left), Modifiers::default());
    render(cx);
    view.update(cx, |shell, _| {
        let frame = shell
            .graph_view
            .canvas_frame
            .read()
            .expect("canvas published");
        assert_eq!(frame.world.wires.len(), 1, "the picked wire paints free");
        assert!(
            !frame
                .world
                .wires
                .iter()
                .any(|wire| wire.dst_port == gain.1.unwrap())
        );
    });
    cx.simulate_mouse_up(sink_input, MouseButton::Left, Modifiers::default());
    wait_for_graph(&view, cx, |graph| graph.graph.edges().len() == 1);
    assert_eq!(edges(&view, cx), vec![(source.0, sink.0)]);
    view.update(cx, |shell, _| {
        assert!(shell.graph_gestures.connection_drag.is_none())
    });

    // Restore: picking source -> sink up and dropping it back on sink's own
    // input commits nothing.
    let frame = canvas_frame(&view, cx);
    let sink_input = position(&frame, frame.nodes[index_of(&frame, sink.0)].inputs[0]);
    let void = frame.bounds.origin + point(px(40.), frame.bounds.size.height - px(40.));
    cx.simulate_mouse_down(sink_input, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(void, Some(MouseButton::Left), Modifiers::default());
    render(cx);
    cx.simulate_mouse_move(sink_input, Some(MouseButton::Left), Modifiers::default());
    render(cx);
    cx.simulate_mouse_up(sink_input, MouseButton::Left, Modifiers::default());
    view.update(cx, |shell, cx| {
        assert!(shell.graph_gestures.connection_drag.is_none());
        assert!(!shell.state.read(cx).pending_request);
    });
    assert_eq!(edges(&view, cx), vec![(source.0, sink.0)]);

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
    let mut expected = vec![(source.0, gain.0), (source.0, sink.0)];
    expected.sort();
    assert_eq!(edges(&view, cx), expected);

    // Drop: picking source -> sink up off sink and letting go over empty
    // canvas disconnects it.
    let frame = canvas_frame(&view, cx);
    let sink_input = position(&frame, frame.nodes[index_of(&frame, sink.0)].inputs[0]);
    cx.simulate_mouse_down(sink_input, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(void, Some(MouseButton::Left), Modifiers::default());
    render(cx);
    cx.simulate_mouse_up(void, MouseButton::Left, Modifiers::default());
    wait_for_graph(&view, cx, |graph| graph.graph.edges().len() == 1);
    assert_eq!(edges(&view, cx), vec![(source.0, gain.0)]);
    finish_service(runtime);
}

#[gpui_kit::test]
fn port_click_selects_port_and_owner_without_mutating_topology(cx: &mut gpui_kit::TestAppContext) {
    use crate::service::{AppRequest, GraphEdit};
    use moiren_core::graph::NodeKind;
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    let gain = add_node(&view, cx, NodeKind::Gain);
    view.update(cx, |shell, cx| {
        let (source_out, gain_in) = {
            let graph = &shell.state.read(cx).snapshot.graph.graph;
            let source = graph
                .nodes()
                .iter()
                .find(|node| node.kind() == NodeKind::Source)
                .unwrap();
            (
                source.outputs()[0].id(),
                graph.get_node(gain).unwrap().inputs()[0].id(),
            )
        };
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::EditGraph(GraphEdit::Connect {
                source: source_out,
                destination: gain_in,
            }));
        });
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    wait_for_graph(&view, cx, |graph| {
        graph.graph.edges().iter().any(|edge| edge.dst() == gain)
    });
    settle_panels(cx);

    let (edge_before, src_node, src_port, dst_node, dst_port) = view.read_with(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        let edge = graph
            .edges()
            .iter()
            .find(|edge| edge.dst() == gain)
            .expect("source -> gain edge");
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
