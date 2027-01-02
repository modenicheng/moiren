use super::*;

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
            shell.state.read(cx).snapshot.graph.nodes.len() == 3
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

#[gpui_kit::test]
fn library_spawn_selects_only_the_new_node(cx: &mut gpui_kit::TestAppContext) {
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
    // A sidebar press that creates nothing (the already active Nodes tab)
    // must leave the canvas selection exactly as it was: the library no
    // longer deselects on a background press.
    cx.update(|window, cx| window.click("library-tab-nodes", cx));
    cx.update(|window, cx| window.render_frame(cx));
    view.update(cx, |shell, _| {
        assert_eq!(shell.selection.node, Some(previous));
        assert_eq!(
            shell.selection.nodes.iter().copied().collect::<Vec<_>>(),
            vec![previous]
        );
    });
    // Pressing a library card spawns the new node and replaces the selection
    // with only the spawned node, so the old node never rides along with it.
    cx.update(|window, cx| window.click("add-Gain", cx));
    wait_for_graph(&view, cx, |graph| graph.nodes.len() == baseline + 1);
    // The spawn finished on that render: the new node is the whole selection.
    let spawned = view.update(cx, |shell, _| {
        let spawned = shell.selection.node.expect("spawned node selected");
        assert_ne!(spawned, previous);
        assert_eq!(
            shell.selection.nodes.iter().copied().collect::<Vec<_>>(),
            vec![spawned]
        );
        spawned
    });
    // The inspector keeps the selection it edits: pressing its title area
    // changes nothing.
    let inspector = cx.update(|window, _| window.find("graph-inspector").bounds());
    let title = inspector.origin + point(px(12.), px(12.));
    cx.simulate_mouse_down(title, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(title, MouseButton::Left, Modifiers::default());
    view.update(cx, |shell, _| {
        assert_eq!(shell.selection.node, Some(spawned));
        assert_eq!(
            shell.selection.nodes.iter().copied().collect::<Vec<_>>(),
            vec![spawned]
        );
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
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == moiren_core::graph::NodeKind::Sink)
            .unwrap()
            .id()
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
    expected: &[super::super::binding_choices::BindingChoice],
    namespace: &dyn Fn(&super::super::binding_choices::BindingTarget) -> gpui_kit::SharedString,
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
        shell.graph_view.binding_menu = Some(super::super::BindingMenu {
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
            let class =
                super::super::binding_choices::effective_source_class(snapshot, entry, stored);
            super::super::binding_choices::source_choices(snapshot, entry, class)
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

/// The context menu's delete honours the band: a right click on a card
/// outside the current band deletes only that card and leaves the band
/// (and its selection) alone; a right click on a card inside the band
/// removes the whole band in one step and clears the selection with it.
#[gpui_kit::test]
fn context_menu_delete_takes_the_band_only_when_the_card_is_in_it(
    cx: &mut gpui_kit::TestAppContext,
) {
    use gpui_kit::{Modifiers, MouseButton};
    use moiren_core::graph::NodeKind;
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    let in_band = add_node(&view, cx, NodeKind::Gain);
    let outside = add_node(&view, cx, NodeKind::Gain);
    let gain = view.update(cx, |shell, cx| {
        let gain = shell.state.read(cx).snapshot.graph.nodes[1].id;
        shell.selection.nodes.clear();
        shell.selection.nodes.insert(gain);
        shell.selection.nodes.insert(in_band);
        shell.selection.node = Some(gain);
        cx.notify();
        gain
    });
    let right_click_delete = |view: &Entity<StudioShell>,
                              node: moiren_core::graph::NodeId,
                              cx: &mut VisualTestContext| {
        let frame = canvas_frame(view, cx);
        let index = frame
            .world
            .nodes
            .iter()
            .position(|n| n.node_id == Some(node))
            .expect("projected card");
        let at = node_position(&frame, index);
        cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::default());
        cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::default());
        render(cx);
        cx.update(|window, cx| window.click("context-menu-delete", cx));
    };
    let exists = |view: &Entity<StudioShell>,
                  cx: &mut VisualTestContext,
                  node: moiren_core::graph::NodeId| {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell.state.read(cx).snapshot.graph.node(node).is_some()
        })
    };

    // Outside the band: only that card goes, the band and its selection stay.
    right_click_delete(&view, outside, cx);
    wait_until(Duration::from_secs(2), || !exists(&view, cx, outside));
    view.update(cx, |shell, cx| {
        assert!(shell.state.read(cx).snapshot.graph.node(gain).is_some());
        assert!(
            shell.state.read(cx).snapshot.graph.node(in_band).is_some(),
            "a card outside the band must not take the band with it"
        );
        assert_eq!(shell.selection.nodes.len(), 2);
        assert_eq!(shell.selection.node, Some(gain));
    });

    // Inside the band: the whole band goes in one step.
    right_click_delete(&view, in_band, cx);
    wait_until(Duration::from_secs(2), || {
        !exists(&view, cx, in_band) && !exists(&view, cx, gain)
    });
    view.update(cx, |shell, cx| {
        assert!(shell.selection.nodes.is_empty());
        assert!(shell.selection.node.is_none());
        assert!(
            shell.state.read(cx).snapshot.graph.can_undo,
            "the band removal is one undoable step"
        );
    });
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
fn inline_node_rename_tracks_open_state_cancels_on_escape_and_skips_noop_confirm(
    cx: &mut gpui_kit::TestAppContext,
) {
    use moiren_core::graph::NodeKind;
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    let node = add_node(&view, cx, NodeKind::Eq);
    let (initial_label, initial_revision) = view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph;
        (
            crate::ui::presentation::display_label(graph.node(node).unwrap()),
            graph.candidate_revision,
        )
    });
    view.update(cx, |shell, cx| {
        shell.selection.node = Some(node);
        shell.chrome.inspector_open = true;
        cx.notify();
    });
    render(cx);

    cx.update(|window, cx| window.click("node-name-rename", cx));
    render(cx);
    view.update(cx, |shell, cx| {
        assert_eq!(shell.inspector.read(cx).node_name_editing, Some(node));
        assert!(shell.inline_editor_open(cx));
    });

    // Escape discards the inline rename without editing the graph.
    cx.simulate_keystrokes("escape");
    render(cx);
    view.update(cx, |shell, cx| {
        assert_eq!(shell.inspector.read(cx).node_name_editing, None);
        assert!(!shell.inline_editor_open(cx));
        let graph = &shell.state.read(cx).snapshot.graph;
        assert_eq!(
            crate::ui::presentation::display_label(graph.node(node).unwrap()),
            initial_label
        );
        assert_eq!(graph.candidate_revision, initial_revision);
    });

    // Confirming an unchanged label does not dispatch a no-op SetLabel edit.
    cx.update(|window, cx| window.click("node-name-rename", cx));
    render(cx);
    view.update(cx, |shell, cx| {
        shell.confirm_node_rename(cx);
        shell.state.update(cx, |state, _| state.poll());
        let graph = &shell.state.read(cx).snapshot.graph;
        assert_eq!(shell.inspector.read(cx).node_name_editing, None);
        assert_eq!(graph.candidate_revision, initial_revision);
    });
    finish_service(runtime);
}
