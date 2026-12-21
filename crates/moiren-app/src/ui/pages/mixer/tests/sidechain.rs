// Mixer tests: sidechain route tags in input rows and sends.
use super::support::*;
use super::*;

// --- The sidechain `SC` tags --------------------------------------------------

/// Without a sidechain edge the ordinary row carries no `SC` tag: a
/// main-input-only strip reads exactly as before.
#[gpui_kit::test]
fn mixer_row_shows_no_sidechain_tag_without_a_sidechain_edge(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    show_mixer(&view, cx);
    let (compressor, main, _) = feed_compressor(&view, cx, true, false);
    main.expect("the main input is wired");
    cx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .try_find(SharedString::from(format!("input-sc-{compressor:?}")))
                .is_none(),
            "no sidechain edge, no SC tag"
        );
        window
            .find(SharedString::from(format!("input-remove-{compressor:?}")))
            .bounds();
    });
    finish_service(runtime);
}

/// The tag is not tied to the representative edge: with both inputs wired
/// and nothing selected the row still stands for the main edge, and the
/// `SC` tag is already there — a wired sidechain input must stay reachable
/// from the strip even while the row reads the main one.
#[gpui_kit::test]
fn the_sidechain_tag_is_there_without_a_selection(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    show_mixer(&view, cx);
    let (compressor, main, _) = feed_compressor(&view, cx, true, true);
    let (main_edge, _) = main.expect("the main input is wired");
    cx.update(|window, cx| {
        window.render_frame(cx);
        window
            .find(SharedString::from(format!("input-{main_edge:?}")))
            .bounds();
        window
            .find(SharedString::from(format!("input-sc-{compressor:?}")))
            .bounds();
        window
            .find(SharedString::from(format!("input-remove-{compressor:?}")))
            .bounds();
    });
    finish_service(runtime);
}

/// A tag press behaves like a row press: it selects the sidechain route,
/// opens the Inspector, and the row re-renders as that edge's element.
#[gpui_kit::test]
fn clicking_the_sidechain_tag_selects_the_sidechain_route(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    show_mixer(&view, cx);
    let (compressor, main, side) = feed_compressor(&view, cx, true, true);
    let (main_edge, _) = main.expect("the main input is wired");
    let (side_edge, side_route) = side.expect("the sidechain edge is wired");
    cx.update(|window, cx| {
        window.click(SharedString::from(format!("input-sc-{compressor:?}")), cx);
    });
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.selection.route,
            Some(side_route),
            "the tag press selected the sidechain route"
        );
        assert!(
            shell.chrome.inspector_open,
            "the press opens the Inspector like a row press"
        );
    });
    cx.update(|window, cx| {
        window.render_frame(cx);
        window
            .find(SharedString::from(format!("input-{side_edge:?}")))
            .bounds();
        assert!(
            window
                .try_find(SharedString::from(format!("input-{main_edge:?}")))
                .is_none(),
            "the row now stands for the sidechain edge"
        );
        assert!(
            window
                .try_find(SharedString::from(format!("input-add-{compressor:?}")))
                .is_none(),
            "the wired main input keeps the row on the − branch"
        );
        assert!(
            window
                .try_find(SharedString::from(format!("input-cap-{compressor:?}")))
                .is_none(),
            "a single-main-input non-dynamic node has no n/max chip"
        );
    });
    finish_service(runtime);
}

/// The tag follows the row wherever the representative edge goes: with the
/// selection parked on the main input the row is the main edge's element
/// again and the `SC` tag stays, resting.
#[gpui_kit::test]
fn with_the_main_route_selected_the_tag_stays(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    show_mixer(&view, cx);
    let (compressor, main, side) = feed_compressor(&view, cx, true, true);
    let (main_edge, main_route) = main.expect("the main input is wired");
    let (side_edge, _) = side.expect("the sidechain edge is wired");
    view.update(cx, |shell, cx| {
        shell.selection.route = Some(main_route);
        cx.notify();
    });
    cx.update(|window, cx| {
        window.render_frame(cx);
        window
            .find(SharedString::from(format!("input-{main_edge:?}")))
            .bounds();
        assert!(
            window
                .try_find(SharedString::from(format!("input-{side_edge:?}")))
                .is_none(),
            "the row stands for the selected main edge, not the sidechain one"
        );
        window
            .find(SharedString::from(format!("input-sc-{compressor:?}")))
            .bounds();
    });
    finish_service(runtime);
}

/// The single-input row's − removes the edge the row stands for: selecting
/// the sidechain route through the tag, hovering the re-rendered row and
/// pressing − unhooks the sidechain edge, leaves the main input wired and
/// clears the removed route's selection.
#[gpui_kit::test]
fn the_remove_button_disconnects_the_selected_sidechain_route(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    show_mixer(&view, cx);
    let (compressor, main, side) = feed_compressor(&view, cx, true, true);
    let (_, main_route) = main.expect("the main input is wired");
    let (side_edge, side_route) = side.expect("the sidechain edge is wired");
    cx.update(|window, cx| {
        window.click(SharedString::from(format!("input-sc-{compressor:?}")), cx);
    });
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.selection.route,
            Some(side_route),
            "the tag press selected the sidechain route"
        );
    });
    cx.update(|window, cx| {
        window.render_frame(cx);
        // The − rests at opacity 0 until its row is hovered, and a click
        // on an invisible element is refused: hover the row the selected
        // sidechain route stands for first, so the button is revealed.
        window.hover(SharedString::from(format!("input-{side_edge:?}")), cx);
        window.render_frame(cx);
        window.click(
            SharedString::from(format!("input-remove-{compressor:?}")),
            cx,
        );
    });
    poll(&view, cx);
    view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        assert!(
            graph
                .edges()
                .iter()
                .all(|edge| edge.dst_port() != side_route.1),
            "the selected sidechain edge is gone"
        );
        assert!(
            graph
                .edges()
                .iter()
                .any(|edge| edge.dst_port() == main_route.1),
            "the main-input edge survives"
        );
        assert_eq!(
            shell.selection.route, None,
            "the removed route's selection is cleared"
        );
    });
    finish_service(runtime);
}

/// The known boundary: with only the sidechain input wired the row shows
/// that edge — tagged `SC`, as its element, never the empty state — and
/// still offers the + for the free main input.
#[gpui_kit::test]
fn a_sidechain_only_strip_shows_the_sc_tag_and_the_add_button(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    show_mixer(&view, cx);
    let (compressor, main, side) = feed_compressor(&view, cx, false, true);
    assert!(main.is_none(), "the main input stays free");
    let (side_edge, _) = side.expect("the sidechain edge is wired");
    cx.update(|window, cx| {
        window.render_frame(cx);
        window
            .find(SharedString::from(format!("input-{side_edge:?}")))
            .bounds();
        window
            .find(SharedString::from(format!("input-sc-{compressor:?}")))
            .bounds();
        window
            .find(SharedString::from(format!("input-add-{compressor:?}")))
            .bounds();
        assert!(
            window
                .try_find(SharedString::from(format!("input-remove-{compressor:?}")))
                .is_none(),
            "an empty main input keeps the +; the mixer never offers a sidechain remove"
        );
        assert!(
            window
                .try_find(SharedString::from(format!("input-empty-{compressor:?}")))
                .is_none(),
            "the sidechain edge represents the strip; the row is not the empty state"
        );
    });
    finish_service(runtime);
}

/// A send landing on a sidechain input is tagged `SC` in the source's Sends
/// list: one source feeding a strip's main and sidechain inputs reads as
/// two distinct rows instead of two same-named ones.
#[gpui_kit::test]
fn a_send_onto_a_sidechain_input_is_tagged_sc(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    show_mixer(&view, cx);
    let (_, main, side) = feed_compressor(&view, cx, true, true);
    let (main_edge, _) = main.expect("the main input is wired");
    let (side_edge, _) = side.expect("the sidechain edge is wired");
    view.update(cx, |shell, cx| {
        // The tags hang off the edges' ids in the source strip's send list:
        // both edges under test leave the source.
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        let source = graph
            .nodes()
            .iter()
            .find(|node| node.kind() == NodeKind::Source)
            .expect("default session has a source")
            .id();
        assert_eq!(graph.get_edge(main_edge).unwrap().src(), source);
        assert_eq!(graph.get_edge(side_edge).unwrap().src(), source);
    });
    cx.update(|window, _| {
        assert!(
            window
                .try_find(SharedString::from(format!("send-sc-{side_edge:?}")))
                .is_some(),
            "the send onto the sidechain input is tagged SC"
        );
        assert!(
            window
                .try_find(SharedString::from(format!("send-sc-{main_edge:?}")))
                .is_none(),
            "the send onto the main input is not tagged"
        );
    });
    finish_service(runtime);
}

/// An unconfirmed plugin input — a bus the descriptor reports `Aux`, what
/// VST2 extras are — is tagged `AUX` in the strip's input row and in the
/// source's Sends list alike, never `SC`: wiring and carrying audio like a
/// sidechain input does not earn the term (design 27 R-8).
#[gpui_kit::test]
fn an_unconfirmed_plugin_input_is_tagged_aux(cx: &mut TestAppContext) {
    let (context, plugin) = plugin_with_roles(&[PluginBusRole::Aux]);
    let (view, cx, runtime) = test_shell_with(cx, context);
    cx.simulate_resize(size(px(1440.), px(900.)));
    show_mixer(&view, cx);
    let aux_in = view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        // The fixture's premise, checked where a failure reads as one: the
        // node is bound and carries the main input plus the declared aux.
        let inputs = graph.get_node(plugin).unwrap().inputs();
        assert_eq!(
            inputs.len(),
            2,
            "the fixture descriptor declares one main plus one aux input"
        );
        let bound = shell
            .state
            .read(cx)
            .snapshot
            .graph
            .node(plugin)
            .expect("service node state")
            .plugin
            .is_some();
        assert!(bound, "the fixture binds the node to a library entry");
        inputs[1].id()
    });
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            // The port ids are plain values before the dispatch: nothing
            // borrowed from the snapshot crosses it.
            let source_out = {
                let graph = &state.snapshot.graph.graph;
                let source = graph
                    .nodes()
                    .iter()
                    .find(|node| node.kind() == NodeKind::Source)
                    .expect("default session has a source");
                graph.get_node(source.id()).unwrap().outputs()[0].id()
            };
            state.dispatch(crate::service::AppRequest::EditGraph(
                crate::service::GraphEdit::Connect {
                    source: source_out,
                    destination: aux_in,
                },
            ));
        });
    });
    poll(&view, cx);
    let edge = view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        graph
            .edges()
            .iter()
            .find(|edge| edge.dst_port() == aux_in)
            .expect("the aux input is wired")
            .id()
    });
    cx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .try_find(SharedString::from(format!("input-aux-{plugin:?}")))
                .is_some(),
            "the unconfirmed extra input is tagged AUX in the input row"
        );
        assert!(
            window
                .try_find(SharedString::from(format!("input-sc-{plugin:?}")))
                .is_none(),
            "nothing declared a sidechain, so there is no SC tag"
        );
        assert!(
            window
                .try_find(SharedString::from(format!("send-aux-{edge:?}")))
                .is_some(),
            "the send onto the unconfirmed input is tagged AUX"
        );
        assert!(
            window
                .try_find(SharedString::from(format!("send-sc-{edge:?}")))
                .is_none(),
            "the send onto the unconfirmed input is not tagged SC"
        );
    });
    finish_service(runtime);
}

/// The tag walks the sidechain routes in port order: the first press takes
/// the first wired sidechain input, the next press advances to the second
/// one, a third wraps back to the first — every sidechain input of the
/// plugin stays one press away (the review's suggestion). Both buses are
/// declared `Sidechain` on purpose: the tag's text and id name the route the
/// next press selects, so they stay `input-sc-…` across the whole walk.
#[gpui_kit::test]
fn pressing_the_tag_walks_the_sidechain_routes_in_port_order(cx: &mut TestAppContext) {
    let (context, plugin) =
        plugin_with_roles(&[PluginBusRole::Sidechain, PluginBusRole::Sidechain]);
    let (view, cx, runtime) = test_shell_with(cx, context);
    cx.simulate_resize(size(px(1440.), px(900.)));
    show_mixer(&view, cx);
    let inputs = view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        let inputs = graph
            .get_node(plugin)
            .unwrap()
            .inputs()
            .iter()
            .map(|port| port.id())
            .collect::<Vec<_>>();
        // The fixture's premise, checked where a failure reads as one.
        let bound = shell
            .state
            .read(cx)
            .snapshot
            .graph
            .node(plugin)
            .expect("service node state")
            .plugin
            .is_some();
        assert!(bound, "the fixture binds the node to a library entry");
        assert_eq!(
            inputs.len(),
            3,
            "the fixture descriptor declares one main plus two sidechains"
        );
        inputs
    });
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            // The port ids are plain values before the dispatch: nothing
            // borrowed from the snapshot crosses it.
            let (source_out, destinations) = {
                let graph = &state.snapshot.graph.graph;
                let source = graph
                    .nodes()
                    .iter()
                    .find(|node| node.kind() == NodeKind::Source)
                    .expect("default session has a source");
                (
                    graph.get_node(source.id()).unwrap().outputs()[0].id(),
                    inputs.to_vec(),
                )
            };
            for destination in destinations {
                state.dispatch(crate::service::AppRequest::EditGraph(
                    crate::service::GraphEdit::Connect {
                        source: source_out,
                        destination,
                    },
                ));
            }
        });
    });
    poll(&view, cx);
    // The three wired routes in port order: main first, then the two
    // sidechain ones.
    let wired: Vec<WiredInput> = view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        inputs
            .iter()
            .map(|port| {
                graph
                    .edges()
                    .iter()
                    .find(|edge| edge.dst_port() == *port)
                    .map(|edge| (edge.id(), (edge.src_port(), edge.dst_port())))
                    .expect("each declared input is wired")
            })
            .collect()
    });
    // Unselected, the row stands for the main edge.
    cx.update(|window, cx| {
        window.render_frame(cx);
        window
            .find(SharedString::from(format!("input-{:?}", wired[0].0)))
            .bounds();
    });
    for expected in [wired[1].1, wired[2].1, wired[1].1] {
        // The first press opens the Inspector and the strip re-lays out, so
        // every press is aimed after a fresh frame.
        cx.update(|window, cx| {
            window.render_frame(cx);
            window.click(SharedString::from(format!("input-sc-{plugin:?}")), cx);
        });
        view.update(cx, |shell, _| {
            assert_eq!(
                shell.selection.route,
                Some(expected),
                "the tag press walks the sidechain routes in port order, wrapping at the end"
            );
        });
    }
    finish_service(runtime);
}
