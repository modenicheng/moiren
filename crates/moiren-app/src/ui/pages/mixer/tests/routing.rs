use super::*;

#[gpui_kit::test]
fn routing_actions_preserve_send_gain_select_the_edge_and_keep_apply_explicit(
    cx: &mut TestAppContext,
) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    let (edge, gain, dst, ports) = view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        let edge = &graph.edges()[0];
        (
            edge.id(),
            edge.params().gain,
            edge.dst(),
            (edge.src_port(), edge.dst_port()),
        )
    });
    cx.update(|window, cx| window.click(SharedString::from(format!("send-mute-{edge:?}")), cx));
    poll(&view, cx);
    view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph;
        let edge = graph.graph.get_edge(edge).unwrap();
        assert!(edge.params().mute);
        assert_eq!(edge.params().gain, gain);
        assert_eq!(graph.active_revision, None);
    });
    settle_panels(cx);
    cx.update(|window, cx| window.click(SharedString::from(format!("input-{edge:?}")), cx));
    view.update(cx, |shell, _| {
        assert_eq!(shell.selection.route, Some(ports));
        assert!(shell.chrome.inspector_open);
        assert_eq!(shell.selection.node, None);
    });
    // Closing the inspector restores room without changing route identity.
    view.update(cx, |shell, cx| {
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    let (slider, bounds) = view.update(cx, |shell, cx| {
        let slider = shell.mixer.presentation.faders[&dst].state.clone();
        let bounds = slider.read(cx).bounds();
        (slider, bounds)
    });
    let minus_six = FaderScale::position(10f64.powf(-6. / 20.));
    let target = point(
        bounds.center().x,
        bounds.top() + bounds.size.height * minus_six,
    );
    cx.simulate_mouse_down(target, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(target, MouseButton::Left, Modifiers::default());
    poll(&view, cx);
    view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph;
        let db = 20. * graph.node(dst).unwrap().mixer.gain.log10();
        assert!(
            (db + 6.).abs() < 0.02,
            "shared inverse pointer mapping produced {db} dB"
        );
        assert!(slider.read(cx).value().end().is_finite());
        assert_eq!(graph.active_revision, None);
    });
    finish_service(runtime);
}

/// The strip's 18 px icon controls are real buttons (D6): the dense box is a
/// deliberate mixer exception, but it still joins the tab order, takes
/// keyboard focus and activates from Enter/Space. The pointer press must not
/// leak to the row underneath and select its route.
#[gpui_kit::test]
fn routing_icon_buttons_take_focus_and_activate_from_the_keyboard(cx: &mut TestAppContext) {
    use moiren_core::graph::SendTap;

    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    show_mixer(&view, cx);
    let edge = view.update(cx, |shell, cx| {
        shell.state.read(cx).snapshot.graph.graph.edges()[0].id()
    });

    // Send mute: the pointer press focuses the arrow and mutes; Enter runs
    // the same request path and unmutes.
    let mute = SharedString::from(format!("send-mute-{edge:?}"));
    cx.update(|window, cx| {
        window.click(mute.clone(), cx);
        assert_eq!(
            window.find(mute.clone()).focused(),
            Some(true),
            "the send mute control must take keyboard focus"
        );
    });
    poll(&view, cx);
    view.update(cx, |shell, cx| {
        assert!(
            shell
                .state
                .read(cx)
                .snapshot
                .graph
                .graph
                .get_edge(edge)
                .unwrap()
                .params()
                .mute
        );
        assert_eq!(
            shell.selection.route, None,
            "the icon press must not select the row underneath"
        );
    });
    cx.update(|window, cx| window.press("enter", cx));
    poll(&view, cx);
    view.update(cx, |shell, cx| {
        assert!(
            !shell
                .state
                .read(cx)
                .snapshot
                .graph
                .graph
                .get_edge(edge)
                .unwrap()
                .params()
                .mute,
            "Enter must toggle the same send mute a click does"
        );
    });

    // PRE/POST: the shared ghost button keeps its 18 px box and activates
    // from Space without selecting the send row.
    let tap = SharedString::from(format!("send-pre-{edge:?}"));
    cx.update(|window, cx| {
        window.click(tap.clone(), cx);
        assert_eq!(
            window.find(tap.clone()).focused(),
            Some(true),
            "the PRE/POST control must take keyboard focus"
        );
    });
    poll(&view, cx);
    view.update(cx, |shell, cx| {
        assert_eq!(
            shell
                .state
                .read(cx)
                .snapshot
                .graph
                .graph
                .get_edge(edge)
                .unwrap()
                .params()
                .tap,
            SendTap::PreFader
        );
        assert_eq!(
            shell.selection.route, None,
            "the PRE/POST press must not select the send row"
        );
    });
    cx.update(|window, cx| window.press("space", cx));
    poll(&view, cx);
    view.update(cx, |shell, cx| {
        assert_eq!(
            shell
                .state
                .read(cx)
                .snapshot
                .graph
                .graph
                .get_edge(edge)
                .unwrap()
                .params()
                .tap,
            SendTap::PostFader,
            "Space must toggle PRE/POST back"
        );
    });
    finish_service(runtime);
}

/// == tests appended from feat/overlay-scrollbars ==
/// An edge edit must hit every strip's cache equally: the routing rows
/// moved out of the cached body, so edges render nowhere inside the cache
/// and the pruned key no longer compares the touching edges (the old key
/// rebuilt the two endpoint strips while their siblings replayed). The live
/// sections pick the new rows up on the same notification.
#[gpui_kit::test]
fn edge_edits_hit_every_strip_cache_equally_after_the_routing_split(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    let gain = add_node(&view, cx, NodeKind::Gain, 2);
    let (source, destination) = view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        let source = graph
            .nodes()
            .iter()
            .find(|node| !node.outputs().is_empty())
            .unwrap()
            .outputs()[0]
            .id();
        let destination = graph.get_node(gain).unwrap().inputs()[0].id();
        (source, destination)
    });
    poll(&view, cx);
    // The inspector's closing spring and the sliders' first value write-backs
    // churn rebuilds for about a second after opening; let them drain so the
    // baseline counts a steady state (including the new Gain strip's initial
    // PanelHost key capture on a shell notification).
    cx.update(|window, cx| window.render_frame(cx));
    view.update(cx, |_, cx| cx.notify());
    settle_panels(cx);
    poll(&view, cx);
    let before = view.read_with(cx, |shell, cx| {
        let deltas: Vec<usize> = shell
            .mixer
            .presentation
            .strips
            .values()
            .map(|host| host.read(cx).rebuild_count())
            .collect();
        (deltas, shell.trace.borrow().strip_renders)
    });
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(crate::service::AppRequest::EditGraph(
                crate::service::GraphEdit::Connect {
                    source,
                    destination,
                },
            ));
        });
        cx.notify();
    });
    poll(&view, cx);
    // The new send slider's first value write-back rides the same churn;
    // let it drain before counting.
    settle_panels(cx);
    poll(&view, cx);
    cx.update(|window, cx| window.render_frame(cx));
    let after = view.read_with(cx, |shell, cx| {
        let deltas: Vec<usize> = shell
            .mixer
            .presentation
            .strips
            .values()
            .map(|host| host.read(cx).rebuild_count())
            .collect();
        (deltas, shell.trace.borrow().strip_renders)
    });
    let per_strip: Vec<usize> = after
        .0
        .iter()
        .zip(before.0.iter())
        .map(|(a, b)| a - b)
        .collect();
    assert!(
        per_strip.iter().all(|d| *d == per_strip[0]),
        "an edge edit must hit every strip's cache equally, got {per_strip:?}"
    );
    assert!(
        after.1 >= before.1,
        "the connect publish must have gone through"
    );
    // The live routing section shows the new row on the same frame.
    assert!(
        view.read_with(cx, |shell, cx| shell
            .state
            .read(cx)
            .snapshot
            .graph
            .graph
            .edges()
            .iter()
            .any(|edge| {
                edge.src_port() == source && edge.dst_port() == destination
            })),
        "the connect must have published"
    );
    finish_service(runtime);
}

/// Opens a strip's input dropdown and waits until it registers in a completed
/// frame. One click + one frame is an assumption, not a guarantee: springs and
/// the meter pump run on real time while the test clock parks, so the strip
/// layout can shift between the click's own frames and the press can land
/// beside the button's hitbox — eaten silently, with the dropdown never
/// opening. Re-issuing the click is idempotent (the open handler only ever
/// sets the same popover), so click until the dropdown registers, bounded.
fn open_input_dropdown(cx: &mut VisualTestContext, node: NodeId) {
    wait_until(Duration::from_secs(2), || {
        cx.update(|window, cx| {
            window.click(SharedString::from(format!("input-add-{node:?}")), cx);
            window.render_frame(cx);
            window
                .try_find(SharedString::from(format!("input-popover-{node:?}")))
                .is_some()
        })
    });
    cx.update(|window, cx| {
        window.render_frame(cx);
        window
            .find(SharedString::from(format!("input-popover-{node:?}")))
            .bounds();
    });
}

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
            heights.iter().all(|h| *h == px(IO_EXPANDED_H)),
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
            heights.iter().all(|h| *h == px(IO_COLLAPSED_H)),
            "one head folds every strip: {heights:?}"
        );
    });
    cx.update(|window, cx| window.click(head.clone(), cx));
    cx.update(|window, cx| {
        let heights = io_heights(window, cx);
        assert!(
            heights.iter().all(|h| *h == px(IO_EXPANDED_H)),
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
    let second_feeder = add_node(&view, cx, NodeKind::Gain, 2);
    let bus = add_node(&view, cx, NodeKind::Bus, 2);
    let feeders = view.update(cx, |shell, cx| {
        let snapshot = &shell.state.read(cx).snapshot.graph;
        assert!(snapshot.graph.get_node(bus).unwrap().inputs().is_empty());
        let source = snapshot
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == NodeKind::Source)
            .unwrap()
            .id();
        [source, second_feeder]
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

/// A routing row's click selects the edge; its double click jumps to the
/// Graph page with the same wire selected.
#[gpui_kit::test]
fn routing_rows_select_and_double_click_jumps_to_the_graph(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    show_mixer(&view, cx);
    settle_panels(cx);
    let (edge, ports) = view.update(cx, |shell, cx| {
        let edge = &shell.state.read(cx).snapshot.graph.graph.edges()[0];
        (edge.id(), (edge.src_port(), edge.dst_port()))
    });
    // Single click selects on the input row.
    cx.update(|window, cx| {
        window.click(SharedString::from(format!("input-{edge:?}")), cx);
    });
    view.update(cx, |shell, _| {
        assert_eq!(shell.selection.route, Some(ports));
        assert!(shell.chrome.inspector_open);
        assert!(matches!(
            shell.presentation.workspace,
            WorkspaceView::Page(Page::Mixer)
        ));
    });
    // The single click opened the right-hand inspector, which slides the
    // right-docked Sink strip left; let the panel spring settle so the input
    // row sits at its final position before the double-click lands.
    settle_panels(cx);
    // Double click jumps on both rows.
    cx.update(|window, cx| {
        window.double_click(SharedString::from(format!("input-{edge:?}")), cx);
    });
    view.update(cx, |shell, _| {
        assert!(matches!(
            shell.presentation.workspace,
            WorkspaceView::Page(Page::Graph)
        ));
        assert_eq!(shell.selection.route, Some(ports));
    });
    cx.update(|window, cx| {
        view.update(cx, |shell, cx| {
            shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
            cx.notify();
        });
        window.render_frame(cx);
    });
    cx.update(|window, cx| {
        window.double_click(SharedString::from(format!("send-row-{edge:?}")), cx);
    });
    view.update(cx, |shell, _| {
        assert!(matches!(
            shell.presentation.workspace,
            WorkspaceView::Page(Page::Graph)
        ));
    });
    finish_service(runtime);
}

/// The send bar's whole value chain is one number: the pointer fraction the
/// kit reports becomes the slider value, the fill paints that same fraction,
/// and the committed gain is that fraction's inverse through the shared
/// scale — so the bar lands exactly under the mouse in both directions.
/// (Regression: the fill once re-derived its width through a dB detour that
/// was not in the drag's value space, so the painted bar barely moved.)
#[gpui_kit::test]
fn send_bar_drag_paints_and_commits_the_pointer_fraction(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    show_mixer(&view, cx);
    let edge = view.update(cx, |shell, cx| {
        shell.state.read(cx).snapshot.graph.graph.edges()[0].id()
    });
    let (origin, loud, quiet) = cx.update(|window, _| {
        let bounds = window
            .find(SharedString::from(format!("send-track-{edge:?}")))
            .bounds();
        let at = |fraction: f32| {
            point(
                bounds.left() + bounds.size.width * fraction,
                bounds.top() + px(2.),
            )
        };
        (at(0.), at(0.75), at(0.10))
    });
    cx.simulate_mouse_down(origin, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(loud, Some(MouseButton::Left), Modifiers::default());
    cx.update(|window, cx| window.render_frame(cx));
    cx.simulate_mouse_move(quiet, Some(MouseButton::Left), Modifiers::default());
    cx.update(|window, cx| window.render_frame(cx));
    cx.simulate_mouse_up(quiet, MouseButton::Left, Modifiers::default());
    poll(&view, cx);
    // The slider value — the number the fill paints — sits at the pointer's
    // final fraction, and the graph carries the gain of that same fraction.
    view.update(cx, |shell, cx| {
        let value = shell.mixer.presentation.sends[&edge]
            .state
            .read(cx)
            .value()
            .end();
        assert!(
            (value - 0.10).abs() < 0.01,
            "the fill fraction follows the pointer: {value}"
        );
        let gain = shell
            .state
            .read(cx)
            .snapshot
            .graph
            .graph
            .get_edge(edge)
            .unwrap()
            .params()
            .gain;
        let expected = send_gain(0.10);
        assert!(
            (gain - expected).abs() < 0.01,
            "the committed gain is the pointer fraction's gain: {gain} vs {expected}"
        );
    });
    // The painted bar itself: the fill's width is the same fraction of the
    // track, measured in pixels — the regression this pins is the paint, not
    // just the value underneath it.
    let fill = view.update(cx, |shell, _| {
        SharedString::from(format!(
            "send-fill-{}",
            shell.mixer.presentation.sends[&edge].state.entity_id()
        ))
    });
    cx.update(|window, _| {
        let track = window
            .find(SharedString::from(format!("send-track-{edge:?}")))
            .bounds();
        let fill = window.find(fill).bounds();
        let fraction = fill.size.width / track.size.width;
        assert!(
            (fraction - 0.10).abs() < 0.01,
            "the painted fill sits at the pointer fraction: {fraction}"
        );
    });
    finish_service(runtime);
}

/// One wheel notch is the same 1 dB on a strip fader and on a send bar: both
/// slots carry `editors::fader_step`, and this drives the real gesture
/// surface of each — the fader's track and the send bar — through the same
/// `Lines { y: 1. }` notch the kit classifies as one detent. Each control is
/// driven on its own axis, because a send bar is laid out horizontally: the
/// fader takes a vertical notch, the bar a horizontal one, and both must
/// still move their gain by the same decibel amount.
#[gpui_kit::test]
fn one_wheel_notch_moves_a_strip_fader_and_a_send_by_the_same_one_db(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    show_mixer(&view, cx);
    let node = view.update(cx, |shell, _| shell.mixer.presentation.order[0]);
    let edge = view.update(cx, |shell, cx| {
        shell.state.read(cx).snapshot.graph.graph.edges()[0].id()
    });
    // Both slots start from unity, so one notch up runs the slot's own step
    // once: the two resulting gains must be the same number.
    view.update(cx, |shell, cx| {
        let mixer = shell
            .state
            .read(cx)
            .snapshot
            .graph
            .node(node)
            .expect("strip node")
            .mixer;
        shell.state.update(cx, |state, _| {
            state.dispatch(crate::service::AppRequest::EditGraph(
                crate::service::GraphEdit::SetMixer {
                    node,
                    state: crate::service::MixerState { gain: 1., ..mixer },
                },
            ));
        });
    });
    poll(&view, cx);
    let fader_center = view.update(cx, |shell, cx| {
        shell.mixer.presentation.faders[&node]
            .state
            .read(cx)
            .bounds()
            .center()
    });
    let send_center = cx.update(|window, _| {
        window
            .find(SharedString::from(format!("send-track-{edge:?}")))
            .bounds()
            .center()
    });
    let notch = |cx: &mut VisualTestContext, position, delta| {
        cx.simulate_event(ScrollWheelEvent {
            position,
            delta,
            ..Default::default()
        });
        cx.update(|window, cx| window.render_frame(cx));
    };
    // The fader is vertical: wheel up. The send bar is horizontal: wheel
    // right. Both are one whole-line notch, one step in gain.
    notch(cx, fader_center, ScrollDelta::Lines(point(0., 1.)));
    poll(&view, cx);
    let fader_gain = view.update(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .node(node)
            .expect("strip node")
            .mixer
            .gain
    });
    notch(cx, send_center, ScrollDelta::Lines(point(1., 0.)));
    poll(&view, cx);
    let send_gain_now = view.update(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .graph
            .get_edge(edge)
            .expect("send edge")
            .params()
            .gain
    });
    let db = |gain: f64| 20. * gain.log10();
    assert!(
        (db(fader_gain) - 1.).abs() < 0.01,
        "one notch on the strip fader from unity is +1 dB, got {} dB",
        db(fader_gain)
    );
    assert!(
        (db(send_gain_now) - db(fader_gain)).abs() < 1e-6,
        "the same notch moved the send {} dB and the strip fader {} dB",
        db(send_gain_now),
        db(fader_gain)
    );
    finish_service(runtime);
}
