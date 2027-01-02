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
            shell.state.read(cx).snapshot.graph.nodes.len() == 3
        })
    });
    // The canvas key handler owns focus on the graph page; the keystroke
    // bubbles to the shell's undo action.
    cx.simulate_keystrokes("ctrl-z");
    wait_until(Duration::from_secs(2), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell.state.read(cx).snapshot.graph.nodes.len() == 2
        })
    });
    cx.simulate_keystrokes("ctrl-y");
    wait_until(Duration::from_secs(2), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell.state.read(cx).snapshot.graph.nodes.len() == 3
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
    let (view, cx, runtime) = crate::ui::shell::test_harness::test_shell_with_gain_pan(cx);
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
    let (view, cx, runtime) = crate::ui::shell::test_harness::test_shell_with_gain_pan(cx);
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
            let graph = &shell.state.read(cx).snapshot.graph;
            graph.nodes.len() == 5 && graph.can_undo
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

#[gpui_kit::test]
fn graph_page_readout_editors_keep_focus_and_their_undo(cx: &mut gpui_kit::TestAppContext) {
    use crate::service::{AppRequest, GraphEdit};
    let (view, cx, runtime) = crate::ui::shell::test_harness::test_shell_with_gain_pan(cx);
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
