// Mixer tests: the I/O block and its input dropdown.
use super::support::*;
use super::*;

// --- The reworked I/O block --------------------------------------------------

/// The I/O block's whole point: every strip carries the same height, and the
/// Sends head folds the list on every strip at once, so the meters below
/// stay aligned however the routing differs.
#[gpui_kit::test]
fn io_block_heights_are_uniform_and_fold_globally(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    show_mixer(&view, cx);
    let order = view.update(cx, |shell, _| shell.mixer.presentation.order.clone());
    assert!(order.len() > 1, "the default session starts with strips");
    let io_heights = |window: &mut gpui_kit::Window, cx: &mut gpui_kit::App| {
        window.render_frame(cx);
        order
            .iter()
            .map(|id| {
                window
                    .find(SharedString::from(format!("io-{id:?}")))
                    .bounds()
                    .size
                    .height
            })
            .collect::<Vec<_>>()
    };
    cx.update(|window, cx| {
        let heights = io_heights(window, cx);
        assert!(
            heights
                .iter()
                .all(|h| *h == px(super::routing::IO_EXPANDED_H)),
            "every strip expanded: {heights:?}"
        );
    });
    let head = view.update(cx, |shell, _| {
        SharedString::from(format!(
            "sends-head-{:?}",
            shell.mixer.presentation.order[0]
        ))
    });
    cx.update(|window, cx| window.click(head.clone(), cx));
    cx.update(|window, cx| {
        let heights = io_heights(window, cx);
        assert!(
            heights
                .iter()
                .all(|h| *h == px(super::routing::IO_COLLAPSED_H)),
            "one head folds every strip: {heights:?}"
        );
    });
    cx.update(|window, cx| window.click(head.clone(), cx));
    cx.update(|window, cx| {
        let heights = io_heights(window, cx);
        assert!(
            heights
                .iter()
                .all(|h| *h == px(super::routing::IO_EXPANDED_H)),
            "one head unfolds every strip: {heights:?}"
        );
    });
    finish_service(runtime);
}

/// The dropdown is a live multi-select: checking a candidate connects it to
/// the node's lowest free input port at once and the list stays open for the
/// next pick; unchecking disconnects. The single-input row swaps its ghost
/// button to the − remove control while occupied.
#[gpui_kit::test]
fn input_dropdown_connects_at_the_free_port_and_the_row_swaps_to_remove(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    show_mixer(&view, cx);
    let gain = add_node(&view, cx, NodeKind::Gain, 2);
    let source = view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph;
        graph
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == NodeKind::Source)
            .map(|node| node.id())
            .expect("default session has a source")
    });
    // Empty and able: the row carries the persistent +, never the −.
    cx.update(|window, cx| {
        window.render_frame(cx);
        window
            .find(SharedString::from(format!("input-add-{gain:?}")))
            .bounds();
        assert!(
            window
                .try_find(SharedString::from(format!("input-remove-{gain:?}")))
                .is_none(),
            "an empty node must not offer a remove control"
        );
    });
    // Open the dropdown and check the source: the edge lands on the Gain's
    // only input port, and the list stays open.
    open_input_dropdown(cx, gain);
    cx.update(|window, cx| {
        window.click(SharedString::from(format!("input-pop-row-{source:?}")), cx);
    });
    poll(&view, cx);
    view.update(cx, |shell, cx| {
        let graph = shell.state.read(cx).snapshot.graph.clone();
        let edge = graph
            .graph
            .edges()
            .iter()
            .find(|edge| edge.dst() == gain)
            .expect("checking the source connects it");
        assert_eq!(edge.src(), source);
        let free = graph.graph.get_node(gain).unwrap().inputs()[0].id();
        assert_eq!(edge.dst_port(), free, "the edge takes the free input port");
    });
    view.update(cx, |shell, _| {
        assert!(
            shell.mixer.presentation.input_popover.is_some(),
            "the list stays open for the next pick"
        );
    });
    cx.update(|window, cx| {
        window.render_frame(cx);
        window
            .find(SharedString::from(format!("input-popover-{gain:?}")))
            .bounds();
        window
            .find(SharedString::from(format!("input-remove-{gain:?}")))
            .bounds();
        assert!(
            window
                .try_find(SharedString::from(format!("input-add-{gain:?}")))
                .is_none(),
            "an occupied single-input node swaps + for −"
        );
    });
    // Unchecking disconnects through the same row.
    cx.update(|window, cx| {
        window.click(SharedString::from(format!("input-pop-row-{source:?}")), cx);
    });
    poll(&view, cx);
    view.update(cx, |shell, cx| {
        let graph = shell.state.read(cx).snapshot.graph.clone();
        assert!(
            graph.graph.edges().iter().all(|edge| edge.dst() != gain),
            "unchecking disconnects the candidate"
        );
    });
    finish_service(runtime);
}

/// A press outside the open dropdown dismisses it, like every shell popover.
#[gpui_kit::test]
fn input_dropdown_closes_on_an_outside_press(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    show_mixer(&view, cx);
    let gain = add_node(&view, cx, NodeKind::Gain, 2);
    open_input_dropdown(cx, gain);
    // A press over the first strip's fader area — anywhere off the dropdown
    // box — dismisses it.
    let first = view.update(cx, |shell, _| shell.mixer.presentation.order[0]);
    let outside = cx.update(|window, _| {
        // Press on the first strip's title row: anywhere off the dropdown
        // box dismisses it.
        let strip = window
            .find(SharedString::from(format!("strip-{first:?}")))
            .bounds();
        point(strip.left() + px(80.), strip.bottom() - px(6.))
    });
    cx.simulate_click(outside, Modifiers::default());
    cx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .try_find(SharedString::from(format!("input-popover-{gain:?}")))
                .is_none(),
            "an outside press closes the dropdown"
        );
    });
    view.update(cx, |shell, _| {
        assert!(shell.mixer.presentation.input_popover.is_none());
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn mixer_bus_checks_add_inputs_and_unchecking_removes_only_its_port(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    show_mixer(&view, cx);
    let bus = add_node(&view, cx, NodeKind::Bus, 2);
    let feeders = view.update(cx, |shell, cx| {
        let snapshot = &shell.state.read(cx).snapshot.graph;
        assert!(snapshot.graph.get_node(bus).unwrap().inputs().is_empty());
        [
            snapshot.graph.nodes()[0].id(),
            snapshot.graph.nodes()[1].id(),
        ]
    });
    open_input_dropdown(cx, bus);
    let click = |cx: &mut VisualTestContext, node| {
        cx.update(|window, cx| {
            window.render_frame(cx);
            window.click(SharedString::from(format!("input-pop-row-{node:?}")), cx);
        });
        poll(&view, cx);
    };
    for feeder in feeders {
        click(cx, feeder);
    }
    let retained = view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        let inputs = graph.get_node(bus).unwrap().inputs();
        assert_eq!(inputs.len(), 2);
        inputs[1].id()
    });
    click(cx, feeders[0]);
    view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        let inputs = graph.get_node(bus).unwrap().inputs();
        assert_eq!(inputs.len(), 1);
        assert_eq!(inputs[0].id(), retained);
        let feed = graph.edges().iter().find(|edge| edge.dst() == bus).unwrap();
        assert_eq!((feed.src(), feed.dst_port()), (feeders[1], retained));
    });
    finish_service(runtime);
}

/// Rows the graph would refuse are dead like the at-cap rows: a candidate
/// that already listens to the strip (checking it would close a feedback
/// loop) and one whose output width differs from the free input. Checking
/// them used to dispatch the connection anyway, and the service answered
/// with a fault on both strips; a legal row still connects.
#[gpui_kit::test]
fn input_dropdown_rows_go_dead_for_loops_and_channel_mismatches(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1600.), px(900.)));
    show_mixer(&view, cx);
    let bus = add_node(&view, cx, NodeKind::Bus, 2);
    // The bus feeds a new gain: the gain now listens to the bus.
    let downstream = add_node(&view, cx, NodeKind::Gain, 2);
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            let graph = &state.snapshot.graph.graph;
            let source = graph.get_node(bus).unwrap().outputs()[0].id();
            let destination = graph.get_node(downstream).unwrap().inputs()[0].id();
            state.dispatch(crate::service::AppRequest::EditGraph(
                crate::service::GraphEdit::Connect {
                    source,
                    destination,
                },
            ));
        });
    });
    poll(&view, cx);
    let mono = add_node(&view, cx, NodeKind::Gain, 1);
    let source = view.update(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == NodeKind::Source)
            .map(|node| node.id())
            .expect("default session has a source")
    });
    open_input_dropdown(cx, bus);
    let feeds = |view: &Entity<StudioShell>, cx: &mut VisualTestContext, from: NodeId| {
        view.update(cx, |shell, cx| {
            let graph = &shell.state.read(cx).snapshot.graph;
            assert_eq!(graph.last_error, None, "no rejected connection");
            assert!(graph.faults.is_empty(), "no fault on any strip");
            graph
                .graph
                .edges()
                .iter()
                .any(|edge| edge.src() == from && edge.dst() == bus)
        })
    };
    for blocked in [downstream, mono] {
        cx.update(|window, cx| {
            window.click(SharedString::from(format!("input-pop-row-{blocked:?}")), cx);
        });
        poll(&view, cx);
        assert!(!feeds(&view, cx, blocked), "a dead row must not connect");
    }
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click(SharedString::from(format!("input-pop-row-{source:?}")), cx);
    });
    poll(&view, cx);
    assert!(feeds(&view, cx, source), "a legal row still connects");
    finish_service(runtime);
}
