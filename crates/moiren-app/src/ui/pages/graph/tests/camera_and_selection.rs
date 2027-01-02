use super::*;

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
    let (view, cx, runtime) = crate::ui::shell::test_harness::test_shell_with_gain_pan(cx);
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

/// Delete on a band is one journal step, not one per card: the band used to
/// go as one `RemoveNode` per card, so undo brought the cards back one at a
/// time. One undo now restores the whole band with its wiring.
#[gpui_kit::test]
fn graph_delete_on_a_band_is_a_single_undo_step(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = crate::ui::shell::test_harness::test_shell_with_gain_pan(cx);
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
    let start = frame.bounds.origin + point(px(20.), px(10.));
    let end = frame.bounds.origin + point(px(500.), px(170.));
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::default());
    render(cx);
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
    view.update(cx, |shell, _| assert_eq!(shell.selection.nodes.len(), 2));
    render(cx);
    let before = view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph;
        (graph.graph.clone(), graph.nodes.clone())
    });
    cx.simulate_keystrokes("delete");
    wait_for_graph(&view, cx, |graph| graph.nodes.len() == 2);
    // One journal step brings the whole band back, edges and states included.
    cx.update(|window, cx| {
        view.update(cx, |shell, cx| shell.undo_redo_graph(false, window, cx));
    });
    wait_for_graph(&view, cx, |graph| graph.nodes.len() == 4);
    view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph;
        assert_eq!(graph.graph, before.0);
        assert_eq!(graph.nodes, before.1);
        assert!(graph.can_redo, "the single step is redoable as a whole");
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn graph_curved_wire_click_after_fit_selects_real_edge_without_changing_topology(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime) = crate::ui::shell::test_harness::test_shell_with_gain_pan(cx);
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
