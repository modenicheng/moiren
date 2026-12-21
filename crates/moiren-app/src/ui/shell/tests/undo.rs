// Shell tests: undo journal, editor focus, and inspector panel paint.
use super::*;

#[gpui_kit::test]
fn undo_redo_requests_round_trip_candidate_content(cx: &mut gpui_kit::TestAppContext) {
    use crate::service::{AppRequest, GraphEdit};
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, cx| {
        window.resize(gpui_kit::size(px(1440.), px(900.)));
        window.render_frame(cx);
    });
    let baseline = view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::EditGraph(GraphEdit::AddNode {
                kind: moiren_core::graph::NodeKind::Eq,
                channels: 2,
            }));
        });
        shell.state.read(cx).snapshot.graph.nodes.len()
    });
    wait_until(Duration::from_secs(2), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell.state.read(cx).snapshot.graph.nodes.len() == baseline + 1
                && shell.state.read(cx).snapshot.graph.can_undo
        })
    });
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::UndoGraph);
        });
    });
    wait_until(Duration::from_secs(2), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell.state.read(cx).snapshot.graph.nodes.len() == baseline
        })
    });
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::RedoGraph);
        });
    });
    wait_until(Duration::from_secs(2), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell.state.read(cx).snapshot.graph.nodes.len() == baseline + 1
        })
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn ctrl_z_keystroke_steps_the_undo_journal(cx: &mut gpui_kit::TestAppContext) {
    use crate::service::{AppRequest, GraphEdit};
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|_, cx| super::bind_graph_history_shortcuts(cx));
    cx.update(|window, cx| {
        window.resize(gpui_kit::size(px(1440.), px(900.)));
        window.render_frame(cx);
        window.render_frame(cx);
    });
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::EditGraph(GraphEdit::AddNode {
                kind: moiren_core::graph::NodeKind::Eq,
                channels: 2,
            }));
        });
    });
    wait_until(Duration::from_secs(2), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell.state.read(cx).snapshot.graph.nodes.len() == 5
        })
    });
    // The canvas key handler owns focus on the graph page; the keystroke
    // bubbles to the shell's undo action.
    cx.simulate_keystrokes("ctrl-z");
    wait_until(Duration::from_secs(2), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell.state.read(cx).snapshot.graph.nodes.len() == 4
        })
    });
    cx.simulate_keystrokes("ctrl-y");
    wait_until(Duration::from_secs(2), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell.state.read(cx).snapshot.graph.nodes.len() == 5
        })
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn ctrl_z_in_a_mixer_send_editor_leaves_the_graph_journal_alone(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|_, cx| {
        cx.bind_keys([gpui_kit::KeyBinding::new(
            "ctrl-z",
            super::actions::Undo,
            None,
        )]);
    });
    cx.update(|window, cx| {
        window.resize(gpui_kit::size(px(1440.), px(900.)));
        window.render_frame(cx);
    });
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = pages::WorkspaceView::Page(pages::Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    let handle = view.update(cx, |shell, cx| {
        use gpui_kit::Focusable;
        let edge = shell.state.read(cx).snapshot.graph.graph.edges()[0].id();
        shell.mixer.presentation.send_inputs[&edge]
            .read(cx)
            .focus_handle(cx)
    });
    cx.update(|window, cx| window.focus(&handle, cx));
    // The send-gain editor is a text field: typing_focus must claim it so
    // the shell's undo action declines to step the journal mid-edit.
    view.update(cx, |shell, cx| {
        assert!(shell.typing_focus(&handle, cx));
    });
    let nodes = view.update(cx, |shell, cx| {
        shell.state.read(cx).snapshot.graph.nodes.len()
    });
    cx.simulate_keystrokes("ctrl-z");
    // Give a (wrongly) dispatched undo time to reach the service; the
    // journal must still be where it was.
    std::thread::sleep(Duration::from_millis(400));
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| state.poll());
        assert_eq!(shell.state.read(cx).snapshot.graph.nodes.len(), nodes);
    });
    finish_service(runtime);
}

/// The inspector's click-to-type editors open focused; every root render on
/// the graph page then runs `keep_graph_focus`, which must treat them as
/// typing focus. A family missing from `typing_focus` loses focus on the
/// very next frame, the blur commits the prefilled text, and the editor
/// flashes open and closed (audit SD-2, failure mode B). The balance label
/// editor rides one of the families this fix added.
#[gpui_kit::test]
fn graph_inspector_value_editor_keeps_focus_across_root_renders(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, cx| {
        window.resize(gpui_kit::size(px(1440.), px(900.)));
        window.render_frame(cx);
    });
    // Headless windows start inactive; without activation the focus loss
    // would never dispatch the real Blur that commits and closes the editor.
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    let gain = view.update(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == moiren_core::graph::NodeKind::Gain)
            .expect("fixed session graph holds a gain node")
            .id()
    });
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = pages::WorkspaceView::Page(pages::Page::Graph);
        shell.chrome.inspector_open = true;
        shell.selection.node = Some(gain);
        cx.notify();
    });
    settle_panels(cx);
    cx.update(|window, cx| {
        window.click(
            gpui_kit::SharedString::from(format!("balance-label-{gain:?}")),
            cx,
        );
        window.render_frame(cx);
        window.render_frame(cx);
    });
    let input = view.update(cx, |shell, _| {
        shell.mixer.presentation.balance_inputs[&gain].clone()
    });
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.mixer.presentation.editing_balance,
            Some(gain),
            "the editor must stay open instead of blur-committing the prefill"
        );
    });
    cx.update(|window, cx| {
        use gpui_kit::Focusable;
        let handle = input.read(cx).focus_handle(cx);
        assert!(
            window.focused(cx).is_some_and(|focused| focused == handle),
            "keep_graph_focus must leave a typing-focused inspector editor alone"
        );
    });
    finish_service(runtime);
}

/// The undo gate must cover the inspector's click-to-type families, not just
/// the older send/compressor editors: Ctrl+Z while one of them is focused
/// belongs to the text being typed, not to the graph journal (audit SD-2,
/// failure mode A).
#[gpui_kit::test]
fn ctrl_z_in_an_inspector_value_editor_leaves_the_graph_journal_alone(
    cx: &mut gpui_kit::TestAppContext,
) {
    use crate::service::{AppRequest, GraphEdit};
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|_, cx| {
        cx.bind_keys([gpui_kit::KeyBinding::new(
            "ctrl-z",
            super::actions::Undo,
            None,
        )]);
    });
    cx.update(|window, cx| {
        window.resize(gpui_kit::size(px(1440.), px(900.)));
        window.render_frame(cx);
    });
    // Journal history so a (wrongly) dispatched undo has something to step.
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::EditGraph(GraphEdit::AddNode {
                kind: moiren_core::graph::NodeKind::Eq,
                channels: 2,
            }));
        });
    });
    wait_until(Duration::from_secs(2), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell.state.read(cx).snapshot.graph.can_undo
        })
    });
    let gain = view.update(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == moiren_core::graph::NodeKind::Gain)
            .expect("fixed session graph holds a gain node")
            .id()
    });
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = pages::WorkspaceView::Page(pages::Page::Graph);
        shell.chrome.inspector_open = true;
        shell.selection.node = Some(gain);
        cx.notify();
    });
    settle_panels(cx);
    cx.update(|window, cx| {
        window.click(
            gpui_kit::SharedString::from(format!("balance-label-{gain:?}")),
            cx,
        );
        window.render_frame(cx);
    });
    let handle = view.update(cx, |shell, cx| {
        use gpui_kit::Focusable;
        let handle = shell.mixer.presentation.balance_inputs[&gain]
            .read(cx)
            .focus_handle(cx);
        assert_eq!(shell.mixer.presentation.editing_balance, Some(gain));
        handle
    });
    // The inspector value editor is a text field: typing_focus must claim it
    // so the shell's undo action declines to step the journal mid-edit.
    view.update(cx, |shell, cx| {
        assert!(shell.typing_focus(&handle, cx));
    });
    let nodes = view.update(cx, |shell, cx| {
        shell.state.read(cx).snapshot.graph.nodes.len()
    });
    cx.simulate_keystrokes("ctrl-z");
    // Give a (wrongly) dispatched undo time to reach the service; the
    // journal must still be where it was.
    std::thread::sleep(Duration::from_millis(400));
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| state.poll());
        let graph = &shell.state.read(cx).snapshot.graph;
        assert_eq!(
            graph.nodes.len(),
            nodes,
            "ctrl-z in the editor must not undo the graph"
        );
        assert!(graph.can_undo, "the journal step must still be pending");
    });
    finish_service(runtime);
}

/// Inside the cached inspector panel, a keystroke into a nested editor only
/// updates the editor's `InputState` — nothing notifies the shell or changes
/// the panel key. The nested observer pool is the only path that can carry
/// the keystroke to the screen; a family missing from it blind-types (audit
/// SD-1).
#[gpui_kit::test]
fn inspector_panel_rebuilds_when_a_nested_editor_moves(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, cx| {
        window.resize(gpui_kit::size(px(1440.), px(900.)));
        window.render_frame(cx);
    });
    let gain = view.update(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == moiren_core::graph::NodeKind::Gain)
            .expect("fixed session graph holds a gain node")
            .id()
    });
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = pages::WorkspaceView::Page(pages::Page::Graph);
        shell.chrome.inspector_open = true;
        shell.selection.node = Some(gain);
        cx.notify();
    });
    settle_panels(cx);
    // Opening the editor changes the panel key; the second frame flushes that
    // key-change rebuild so the baseline counts only nested-driven rebuilds.
    cx.update(|window, cx| {
        window.click(
            gpui_kit::SharedString::from(format!("balance-label-{gain:?}")),
            cx,
        );
        window.render_frame(cx);
        window.render_frame(cx);
    });
    let input = view.update(cx, |shell, _| {
        assert_eq!(
            shell.mixer.presentation.editing_balance,
            Some(gain),
            "the editor must be open for the keystroke to be nested"
        );
        shell.mixer.presentation.balance_inputs[&gain].clone()
    });
    let before = view.read_with(cx, |shell, _| shell.trace.borrow().inspector_renders);
    // One keystroke's worth of editor movement: notifies the InputState and
    // nothing else. With the nested pool wired the panel rebuilds on the
    // gate's leading edge; without it the character never reaches the screen.
    cx.update(|window, cx| {
        input.update(cx, |input, cx| input.set_value("L 10", window, cx));
        window.render_frame(cx);
    });
    let after = view.read_with(cx, |shell, _| shell.trace.borrow().inspector_renders);
    // `set_value` moves value and cursor in separate model notifications, so
    // the exact pass count rides the gate; the regression is the flat counter
    // of an unobserved family, so "at least one rebuild" is the invariant.
    assert!(
        after > before,
        "the nested editor notification must rebuild the cached inspector"
    );
    finish_service(runtime);
}

/// The inspector's meter pipeline must stay wired together (audit HY-10,
/// design 17 hazard 9): the inspector's canvases register their tracks into
/// the frame the sidebar hot surface reads, and that layer paints every one.
/// A second `SharedFrame` of the same type at the assembly point compiles,
/// runs, and paints nothing forever with no runtime way to notice — the
/// failure that muted the flyout — so the surface itself must census what it
/// sees and what it paints.
#[gpui_kit::test]
fn inspector_hot_layer_paints_the_registered_meter_tracks(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, cx| {
        window.resize(gpui_kit::size(px(1440.), px(900.)));
        window.render_frame(cx);
    });
    let gain = view.update(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == moiren_core::graph::NodeKind::Gain)
            .expect("fixed session graph holds a gain node")
            .id()
    });
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = pages::WorkspaceView::Page(pages::Page::Graph);
        shell.chrome.inspector_open = true;
        shell.selection.node = Some(gain);
        cx.notify();
    });
    settle_panels(cx);
    // The selection's key change rebuilt the cached panel: `on_rebuild` reset
    // the frame and the fresh subtree's canvases re-registered their tracks;
    // the live hot layer paints them on every rendered frame after that.
    let (registered, painted) = view.update(cx, |shell, cx| {
        let meters = shell.inspector.meter_layer.read(cx).surface();
        let meters = meters.borrow();
        (meters.registered_tracks(), meters.painted_tracks())
    });
    assert!(
        registered > 0,
        "the hot surface must see the inspector's registered meter tracks"
    );
    assert!(
        painted >= registered,
        "the hot layer must paint every registered track"
    );
    finish_service(runtime);
}

/// The EQ editor's live plot crosses the same cached/hot boundary as the
/// inspector meters: the cached panel freezes per-frame paint, so the plate
/// is registered there and painted by the sidebar's EQ plot layer. A layer
/// assembled with a different frame compiles and paints nothing forever, so
/// the surface censuses what it registers and what it paints — and the
/// analyzer trace is injected on the real observation path (the capture
/// fixture) to prove the paint path reads the curve rather than skipping it.
#[gpui_kit::test]
fn inspector_plot_layer_paints_the_registered_plate(cx: &mut gpui_kit::TestAppContext) {
    use crate::service::{AppRequest, GraphEdit};
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, cx| {
        window.resize(gpui_kit::size(px(1440.), px(900.)));
        window.render_frame(cx);
    });
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::EditGraph(GraphEdit::AddNode {
                kind: moiren_core::graph::NodeKind::Eq,
                channels: 2,
            }));
        });
    });
    let eq = wait_for(Duration::from_secs(3), || {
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
                .find(|node| node.kind() == moiren_core::graph::NodeKind::Eq)
                .map(|node| node.id())
        })
    });
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = pages::WorkspaceView::Page(pages::Page::Graph);
        shell.chrome.inspector_open = true;
        shell.selection.node = Some(eq);
        cx.notify();
    });
    settle_panels(cx);
    // A real-shaped analyzer curve without a running session: the capture
    // fixture's injection path, not a substitute level.
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            let points: Vec<f32> = (0..96)
                .map(|index| -24. - 48. * (index as f32 / 95.).powi(2))
                .collect();
            state.node_spectra.inject_curve(eq, &points);
        });
        cx.notify();
    });
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
    });
    let (registered, painted) = view.update(cx, |shell, cx| {
        let plots = shell.inspector.plot_layer.read(cx).surface();
        let plots = plots.borrow();
        (plots.registered_plots(), plots.painted_plots())
    });
    assert!(
        registered > 0,
        "the EQ plot layer must see the inspector's registered plate"
    );
    assert!(
        painted >= registered,
        "the EQ plot layer must paint every registered plate"
    );
    finish_service(runtime);
}

#[gpui_kit::test]
fn graph_page_readout_editors_keep_focus_and_their_undo(cx: &mut gpui_kit::TestAppContext) {
    use crate::service::{AppRequest, GraphEdit};
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|_, cx| {
        cx.bind_keys([gpui_kit::KeyBinding::new(
            "ctrl-z",
            super::actions::Undo,
            None,
        )]);
    });
    cx.update(|window, cx| {
        window.resize(gpui_kit::size(px(1440.), px(900.)));
        window.render_frame(cx);
        window.render_frame(cx);
    });
    // Give the journal one undoable edit so a leaked ctrl-z would show up
    // as a node count change.
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::EditGraph(GraphEdit::AddNode {
                kind: moiren_core::graph::NodeKind::Eq,
                channels: 2,
            }));
        });
    });
    wait_until(Duration::from_secs(2), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell.state.read(cx).snapshot.graph.nodes.len() == 5
        })
    });
    // The shell boots on the graph page, where keep_graph_focus hands
    // keystrokes back to the canvas whenever no known text field owns
    // focus. EVERY mixer editor family (send gains and the strip/inspector
    // readouts: fader, balance, node gain, node pan) must count as a text
    // field: otherwise the canvas steals focus on the next render and
    // ctrl-z steps the journal mid-edit.
    let handles = view.update(cx, |shell, cx| {
        use gpui_kit::Focusable;
        shell
            .mixer
            .presentation
            .text_input_entities()
            .map(|input| input.read(cx).focus_handle(cx))
            .collect::<Vec<_>>()
    });
    assert!(
        handles.len() >= 5,
        "expected send editors plus the four readout families, got {}",
        handles.len()
    );
    for handle in &handles {
        cx.update(|window, cx| window.focus(handle, cx));
        cx.update(|window, cx| window.render_frame(cx));
        view.update(cx, |shell, cx| {
            assert!(shell.typing_focus(handle, cx));
        });
    }
    cx.simulate_keystrokes("ctrl-z");
    // Give a (wrongly) dispatched undo time to reach the service; the
    // journal must still be where it was.
    std::thread::sleep(Duration::from_millis(400));
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| state.poll());
        assert_eq!(shell.state.read(cx).snapshot.graph.nodes.len(), 5);
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn inspector_panel_fills_the_column_even_for_its_empty_state(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, cx| {
        window.resize(gpui_kit::size(px(1440.), px(900.)));
        window.render_frame(cx);
        window.render_frame(cx);
        // Nothing is selected: the graph inspector shows its empty state.
        view.update(cx, |shell, _| {
            assert!(shell.selection.node.is_none() && shell.selection.route.is_none());
        });
        assert!(window.find("inspector-empty").visible());
        // The placeholder illustration rides in a soft tile above the label.
        let art = window.find("inspector-empty-art").bounds();
        assert!(art.size.width > px(56.) && art.size.height > px(56.));
        // Regression: the empty state's panel used to be as short as its
        // label, leaving the rest of the sidebar column transparent so the
        // inspector merged into the workspace background.
        let panel = window.find("graph-inspector").bounds();
        let column = window.find("graph-page").bounds();
        assert_eq!(
            f32::from(panel.size.height),
            f32::from(column.size.height),
            "the panel must fill the sidebar column"
        );
        // The illustration sits roughly centered in the column (the heading
        // above it shifts the optical center up slightly), not at the top.
        let art_center = f32::from(art.origin.y + art.size.height / 2.);
        let panel_center = f32::from(panel.origin.y + panel.size.height / 2.);
        assert!(
            (art_center - panel_center).abs() < 24.,
            "empty state centers vertically ({art_center} vs {panel_center})"
        );
    });
    finish_service(runtime);
}
