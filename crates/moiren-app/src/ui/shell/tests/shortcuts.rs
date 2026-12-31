//! Headless regression tests for the workstation shortcuts (FRONTEND §6.1):
//! `Ctrl+1…4` switch workspaces through the tab strip's own `set_page`,
//! `Ctrl+,` toggles Settings around the untouched workspace, and the file
//! shortcuts reuse the session menu's save / save-as / open paths.

use super::*;
use crate::project::ProjectDocument;
use crate::ui::shell::project::ProjectMessage;

fn render(cx: &mut gpui_kit::VisualTestContext) {
    cx.update(|window, cx| window.render_frame(cx));
}

fn unique_temp_file(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "moiren-shortcut-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

#[gpui_kit::test]
fn ctrl_one_through_four_switch_the_four_workspaces(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|_, cx| bind_shell_shortcuts(cx));
    cx.update(|window, cx| {
        window.resize(size(px(1440.), px(900.)));
        window.render_frame(cx);
        window.render_frame(cx);
    });
    for (keystroke, page, element) in [
        ("ctrl-1", pages::Page::Graph, "graph-page"),
        ("ctrl-2", pages::Page::Mixer, "mixer-page"),
        ("ctrl-3", pages::Page::Matrix, "matrix-page"),
        ("ctrl-4", pages::Page::Devices, "devices-page"),
    ] {
        cx.simulate_keystrokes(keystroke);
        render(cx);
        view.update(cx, |shell, _| {
            assert_eq!(
                shell.presentation.workspace,
                pages::WorkspaceView::Page(page),
                "{keystroke} must land on the tab strip's own page"
            );
        });
        cx.update(|window, _| assert!(window.find(element).visible()));
    }
    finish_service(runtime);
}

#[gpui_kit::test]
fn ctrl_comma_round_trips_settings_and_preserves_the_workspace(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|_, cx| bind_shell_shortcuts(cx));
    cx.update(|window, cx| {
        window.resize(size(px(1440.), px(900.)));
        window.render_frame(cx);
        window.render_frame(cx);
    });
    view.update(cx, |shell, cx| {
        shell.graph_view.camera.pan_x = 123.;
        shell.graph_view.camera.pan_y = 87.;
        shell.graph_view.camera.zoom = 0.89;
        // A hand-adjusted camera: without `adjusted` the canvas paint keeps
        // auto-fitting and would clobber the values below on the return.
        shell.graph_view.camera.adjusted = true;
        shell.selection.node = Some(shell.state.read(cx).snapshot.graph.graph.nodes()[1].id());
    });
    cx.simulate_keystrokes("ctrl-,");
    render(cx);
    cx.update(|window, _| assert!(window.find("settings-page").visible()));
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.presentation.workspace,
            pages::WorkspaceView::Settings {
                resume: pages::Page::Graph
            }
        );
    });
    // Escape returns to the workspace the page replaced, which keeps its
    // camera and selection (the same close path the gear and ✗ drive).
    cx.simulate_keystrokes("escape");
    render(cx);
    cx.update(|window, _| assert!(window.try_find("settings-page").is_none()));
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.presentation.workspace,
            pages::WorkspaceView::Page(pages::Page::Graph)
        );
        assert_eq!(
            (
                shell.graph_view.camera.pan_x,
                shell.graph_view.camera.pan_y,
                shell.graph_view.camera.zoom
            ),
            (123., 87., 0.89),
            "workspace state must survive the settings round trip"
        );
        assert!(shell.selection.node.is_some());
    });
    // Ctrl+, closes it again, like clicking the gear.
    cx.simulate_keystrokes("ctrl-,");
    render(cx);
    cx.update(|window, _| assert!(window.find("settings-page").visible()));
    cx.simulate_keystrokes("ctrl-,");
    render(cx);
    cx.update(|window, _| assert!(window.try_find("settings-page").is_none()));
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.presentation.workspace,
            pages::WorkspaceView::Page(pages::Page::Graph)
        );
    });
    finish_service(runtime);
}

/// A workspace digit under an open Settings page is the keyboard form of
/// clicking that tab: the switch lands on the tab's page and the settings
/// page closes in the same step (the shared `set_page` transition).
#[gpui_kit::test]
fn ctrl_number_while_settings_open_switches_workspace_and_closes_it(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|_, cx| bind_shell_shortcuts(cx));
    cx.update(|window, cx| {
        window.resize(size(px(1440.), px(900.)));
        window.render_frame(cx);
        window.render_frame(cx);
    });
    cx.simulate_keystrokes("ctrl-,");
    render(cx);
    cx.update(|window, _| assert!(window.find("settings-page").visible()));
    cx.simulate_keystrokes("ctrl-2");
    render(cx);
    cx.update(|window, _| {
        assert!(window.try_find("settings-page").is_none());
        assert!(window.find("mixer-page").visible());
    });
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.presentation.workspace,
            pages::WorkspaceView::Page(pages::Page::Mixer)
        );
    });
    cx.simulate_keystrokes("ctrl-1");
    render(cx);
    cx.update(|window, _| assert!(window.find("graph-page").visible()));
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.presentation.workspace,
            pages::WorkspaceView::Page(pages::Page::Graph)
        );
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn leaving_a_page_mid_edit_keeps_shell_shortcuts_alive(cx: &mut gpui_kit::TestAppContext) {
    use gpui_kit::Focusable;
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|_, cx| bind_shell_shortcuts(cx));
    cx.update(|window, cx| {
        window.resize(size(px(1440.), px(900.)));
        window.render_frame(cx);
        window.render_frame(cx);
    });
    // An inline Mixer editor takes focus the way a click on a readout would.
    let focus_mixer_editor = |view: &gpui_kit::Entity<StudioShell>,
                              cx: &mut gpui_kit::VisualTestContext| {
        let handle = view.update(cx, |shell, cx| {
            let input = shell
                .mixer
                .presentation
                .value_inputs
                .values()
                .next()
                .expect("mixer strips carry inline value editors");
            input.read(cx).focus_handle(cx)
        });
        cx.update(|window, cx| window.focus(&handle, cx));
        render(cx);
        view.update(cx, |shell, cx| assert!(shell.typing_focus(&handle, cx)));
        handle
    };
    cx.simulate_keystrokes("ctrl-2");
    render(cx);
    focus_mixer_editor(&view, cx);
    // A tab click bypasses the shortcut's typing guard, so the page's editor
    // is unmounted while still holding window focus: neither page may keep
    // that stale handle as its keyboard owner.
    view.update(cx, |shell, cx| shell.set_page(pages::Page::Graph, cx));
    render(cx);
    cx.simulate_keystrokes("ctrl-3");
    render(cx);
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.presentation.workspace,
            pages::WorkspaceView::Page(pages::Page::Matrix),
            "a stale editor from the Graph return must not eat ctrl-3"
        );
    });
    cx.simulate_keystrokes("ctrl-2");
    render(cx);
    focus_mixer_editor(&view, cx);
    view.update(cx, |shell, cx| shell.set_page(pages::Page::Devices, cx));
    render(cx);
    cx.simulate_keystrokes("ctrl-1");
    render(cx);
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.presentation.workspace,
            pages::WorkspaceView::Page(pages::Page::Graph),
            "a stale editor from the Mixer must not eat ctrl-1"
        );
    });
    finish_service(runtime);
}

/// While a text input owns the keyboard, none of the shell shortcuts may
/// fire: the binding context excludes `Input`, and the handlers re-check
/// the same `typing_focus` set.
#[gpui_kit::test]
fn focused_text_inputs_keep_every_shell_shortcut(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|_, cx| bind_shell_shortcuts(cx));
    cx.update(|window, cx| {
        window.resize(size(px(1440.), px(900.)));
        window.render_frame(cx);
        window.render_frame(cx);
    });
    let handle = view.update(cx, |shell, cx| {
        use gpui_kit::Focusable;
        shell.graph_view.node_search.read(cx).focus_handle(cx)
    });
    cx.update(|window, cx| window.focus(&handle, cx));
    render(cx);
    view.update(cx, |shell, cx| {
        assert!(shell.typing_focus(&handle, cx));
    });
    cx.simulate_keystrokes("ctrl-2");
    cx.simulate_keystrokes("ctrl-,");
    cx.simulate_keystrokes("ctrl-o");
    cx.simulate_keystrokes("ctrl-s");
    cx.simulate_keystrokes("ctrl-shift-s");
    render(cx);
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.presentation.workspace,
            pages::WorkspaceView::Page(pages::Page::Graph),
            "workspace shortcuts must not fire under typing focus"
        );
        assert!(
            !shell.project_io.busy,
            "file shortcuts must not start project IO under typing focus"
        );
    });
    assert!(
        !cx.did_prompt_for_paths(),
        "ctrl-o must not open a dialog under typing focus"
    );
    assert!(
        !cx.did_prompt_for_new_path(),
        "ctrl-s / ctrl-shift-s must not open a dialog under typing focus"
    );
    finish_service(runtime);
}

#[gpui_kit::test]
fn ctrl_s_saves_the_open_project_to_its_path(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|_, cx| bind_shell_shortcuts(cx));
    cx.update(|window, cx| {
        window.resize(size(px(1440.), px(900.)));
        window.render_frame(cx);
        window.render_frame(cx);
    });
    let file = unique_temp_file("save");
    view.update(cx, |shell, _| shell.project_io.path = Some(file.clone()));
    cx.simulate_keystrokes("ctrl-s");
    assert!(
        !cx.did_prompt_for_new_path(),
        "a known path saves in place without a dialog"
    );
    wait_until(Duration::from_secs(2), || {
        cx.run_until_parked();
        view.update(cx, |shell, _| {
            shell.project_io.message == Some(ProjectMessage::Saved) && file.exists()
        })
    });
    view.update(cx, |shell, _| {
        assert_eq!(shell.project_io.path.as_deref(), Some(file.as_path()));
    });
    let _ = std::fs::remove_file(&file);
    finish_service(runtime);
}

#[gpui_kit::test]
fn ctrl_s_without_a_path_prompts_save_as(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|_, cx| bind_shell_shortcuts(cx));
    cx.update(|window, cx| {
        window.resize(size(px(1440.), px(900.)));
        window.render_frame(cx);
        window.render_frame(cx);
    });
    let target = unique_temp_file("save-as");
    cx.simulate_keystrokes("ctrl-s");
    assert!(
        cx.did_prompt_for_new_path(),
        "no known path must fall back to the save-as dialog"
    );
    let selection = target.clone();
    cx.simulate_new_path_selection(move |_| Some(selection));
    wait_until(Duration::from_secs(2), || {
        cx.run_until_parked();
        view.update(cx, |shell, _| {
            shell.project_io.message == Some(ProjectMessage::Saved) && target.exists()
        })
    });
    view.update(cx, |shell, _| {
        assert_eq!(shell.project_io.path.as_deref(), Some(target.as_path()));
    });
    let _ = std::fs::remove_file(&target);
    finish_service(runtime);
}

#[gpui_kit::test]
fn ctrl_shift_s_always_saves_a_new_copy(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|_, cx| bind_shell_shortcuts(cx));
    cx.update(|window, cx| {
        window.resize(size(px(1440.), px(900.)));
        window.render_frame(cx);
        window.render_frame(cx);
    });
    let original = unique_temp_file("save-original");
    view.update(cx, |shell, _| {
        shell.project_io.path = Some(original.clone());
    });
    cx.simulate_keystrokes("ctrl-shift-s");
    assert!(
        cx.did_prompt_for_new_path(),
        "save-as must prompt even when the project already has a path"
    );
    let target = unique_temp_file("save-copy");
    let selection = target.clone();
    cx.simulate_new_path_selection(move |_| Some(selection));
    wait_until(Duration::from_secs(2), || {
        cx.run_until_parked();
        view.update(cx, |shell, _| {
            shell.project_io.message == Some(ProjectMessage::Saved) && target.exists()
        })
    });
    view.update(cx, |shell, _| {
        assert_eq!(shell.project_io.path.as_deref(), Some(target.as_path()));
    });
    assert!(
        !original.exists(),
        "save-as must not write through to the original path"
    );
    let _ = std::fs::remove_file(&original);
    let _ = std::fs::remove_file(&target);
    finish_service(runtime);
}

#[gpui_kit::test]
fn ctrl_o_opens_a_project_file(cx: &mut gpui_kit::TestAppContext) {
    let runtime = spawn_service();
    let handle = runtime.handle();
    let snapshot = initial_projection(&handle);
    let file = unique_temp_file("open");
    let document = ProjectDocument::from_parts(
        "Shortcut opened",
        &snapshot.graph.exports,
        &snapshot.graph.graph,
        &snapshot.graph.nodes,
    )
    .unwrap();
    crate::project::save_project(&file, &document).unwrap();
    let state = cx.new(|_| UiState::new(handle.clone(), snapshot));
    let (view, cx) = shell_with_state(cx, state);
    cx.update(|_, cx| bind_shell_shortcuts(cx));
    cx.update(|window, cx| {
        window.resize(size(px(1440.), px(900.)));
        window.render_frame(cx);
        window.render_frame(cx);
    });
    cx.simulate_keystrokes("ctrl-o");
    assert!(
        cx.did_prompt_for_paths(),
        "ctrl-o must open the project dialog"
    );
    let selection = file.clone();
    cx.simulate_path_prompt_response(move |_| Some(vec![selection]));
    wait_until(Duration::from_secs(2), || {
        cx.run_until_parked();
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell.finish_project_load(cx);
            shell.project_io.path.as_deref() == Some(file.as_path())
        })
    });
    view.update(cx, |shell, _| {
        assert_eq!(shell.project_io.name, "Shortcut opened");
        assert!(matches!(
            shell.project_io.message,
            Some(ProjectMessage::Opened)
        ));
        assert!(!shell.project_io.busy);
    });
    let _ = std::fs::remove_file(&file);
    finish_service(runtime);
}

/// The session menu disables its buttons while a save or load is pending;
/// the keyboard entries observe the same rule instead of stacking dialogs.
#[gpui_kit::test]
fn ctrl_s_and_ctrl_o_stand_down_while_project_io_is_pending(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|_, cx| bind_shell_shortcuts(cx));
    cx.update(|window, cx| {
        window.resize(size(px(1440.), px(900.)));
        window.render_frame(cx);
        window.render_frame(cx);
    });
    view.update(cx, |shell, _| shell.project_io.busy = true);
    cx.simulate_keystrokes("ctrl-s");
    cx.simulate_keystrokes("ctrl-shift-s");
    cx.simulate_keystrokes("ctrl-o");
    assert!(
        !cx.did_prompt_for_new_path(),
        "a pending project write must keep the save dialogs closed"
    );
    assert!(
        !cx.did_prompt_for_paths(),
        "a pending project write must keep the open dialog closed"
    );
    view.update(cx, |shell, _| assert!(shell.project_io.busy));
    finish_service(runtime);
}

#[gpui_kit::test]
fn open_plugin_browser_for_replace_switches_to_graph_plugins_tab(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, cx| {
        window.resize(size(px(1440.), px(900.)));
        window.render_frame(cx);
    });
    let node = view.update(cx, |shell, cx| {
        shell.set_page(pages::Page::Mixer, cx);
        shell.chrome.sidebar_open = false;
        shell.library.tab = crate::ui::shell::sidebar::LibraryTab::Nodes;
        shell.state.read(cx).snapshot.graph.graph.nodes()[0].id()
    });
    render(cx);
    view.update(cx, |shell, cx| {
        shell.open_plugin_browser_for_replace(node, cx);
    });
    render(cx);
    view.read_with(cx, |shell, _| {
        assert_eq!(
            shell.presentation.workspace,
            pages::WorkspaceView::Page(pages::Page::Graph)
        );
        assert!(shell.chrome.sidebar_open);
        assert_eq!(
            shell.library.tab,
            crate::ui::shell::sidebar::LibraryTab::Plugins
        );
        assert_eq!(shell.library.replace_target, Some(node));
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn devices_escape_closes_value_menu_and_page_transitions_dismiss_overlays(
    cx: &mut gpui_kit::TestAppContext,
) {
    use crate::ui::pages::settings::TestValueField as ValueField;
    use crate::ui::shell::fault_popover::FaultPopover;
    use crate::ui::shell::mixer::InputPopover;
    use crate::ui::shell::settings::{Direction, Editor, StreamTarget, ValueMenu};
    use gpui_kit::{Bounds, Entity};

    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, cx| {
        window.resize(size(px(1440.), px(900.)));
        window.render_frame(cx);
    });
    let menu = ValueMenu {
        editor: Editor::Device,
        target: StreamTarget {
            direction: Direction::Output,
            device: None,
        },
        field: ValueField::StreamRate,
        at: point(px(120.), px(120.)),
    };
    let anchor = Bounds {
        origin: point(px(10.), px(10.)),
        size: size(px(10.), px(10.)),
    };
    let node = view.read_with(cx, |shell, cx| {
        shell.state.read(cx).snapshot.graph.graph.nodes()[0].id()
    });
    view.update(cx, |shell, cx| {
        shell.set_page(pages::Page::Devices, cx);
        shell.settings.menu = Some(menu.clone());
        cx.notify();
    });
    render(cx);
    cx.update(|window, cx| {
        let focus = view.read(cx).focus.clone();
        window.focus(&focus, cx);
    });
    cx.simulate_keystrokes("escape");
    render(cx);
    view.read_with(cx, |shell, _| {
        assert!(
            shell.settings.menu.is_none(),
            "Escape on Devices must dismiss the ValueMenu"
        );
    });

    let arm_overlays = |view: &Entity<StudioShell>, cx: &mut gpui_kit::VisualTestContext| {
        view.update(cx, |shell, cx| {
            shell.chrome.project_menu = true;
            shell.chrome.fault_popover = Some(FaultPopover { node: None, anchor });
            shell.graph_view.context_menu =
                Some(pages::graph::ContextMenu::Background { at: (10., 10.) });
            shell.settings.menu = Some(menu.clone());
            shell.mixer.presentation.input_popover = Some(InputPopover { node, anchor });
            cx.notify();
        });
    };
    let assert_cleared = |view: &Entity<StudioShell>, cx: &mut gpui_kit::VisualTestContext| {
        view.read_with(cx, |shell, _| {
            assert!(!shell.chrome.project_menu);
            assert!(shell.chrome.fault_popover.is_none());
            assert!(shell.graph_view.context_menu.is_none());
            assert!(shell.settings.menu.is_none());
            assert!(shell.mixer.presentation.input_popover.is_none());
        });
    };

    arm_overlays(&view, cx);
    view.update(cx, |shell, cx| shell.set_page(pages::Page::Mixer, cx));
    assert_cleared(&view, cx);

    arm_overlays(&view, cx);
    cx.update(|window, cx| {
        view.update(cx, |shell, cx| shell.open_settings(window, cx));
    });
    assert_cleared(&view, cx);

    finish_service(runtime);
}

#[gpui_kit::test]
fn hidden_typing_handle_releases_shell_shortcuts(cx: &mut gpui_kit::TestAppContext) {
    use gpui_kit::Focusable;

    let (view, cx, runtime) = test_shell(cx);
    cx.update(|_, cx| bind_shell_shortcuts(cx));
    cx.update(|window, cx| {
        window.resize(size(px(1440.), px(900.)));
        window.render_frame(cx);
        window.render_frame(cx);
    });
    let search = view.read_with(cx, |shell, cx| {
        shell.graph_view.node_search.read(cx).focus_handle(cx)
    });
    // Focus `node_search`, then collapse the sidebar: the hidden handle must
    // no longer swallow `ctrl-2`.
    cx.update(|window, cx| window.focus(&search, cx));
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.library.tab = crate::ui::shell::sidebar::LibraryTab::Nodes;
        cx.notify();
    });
    render(cx);
    cx.simulate_keystrokes("ctrl-2");
    render(cx);
    view.read_with(cx, |shell, _| {
        assert_eq!(
            shell.presentation.workspace,
            pages::WorkspaceView::Page(pages::Page::Mixer),
            "collapsed node_search must not swallow ctrl-2"
        );
    });

    // Switch back to Graph with sidebar open on the Plugins tab: the hidden
    // `node_search` handle must still yield `ctrl-2`.
    view.update(cx, |shell, cx| {
        shell.set_page(pages::Page::Graph, cx);
        shell.chrome.sidebar_open = true;
        shell.library.tab = crate::ui::shell::sidebar::LibraryTab::Plugins;
        cx.notify();
    });
    render(cx);
    cx.update(|window, cx| window.focus(&search, cx));
    cx.simulate_keystrokes("ctrl-2");
    render(cx);
    view.read_with(cx, |shell, _| {
        assert_eq!(
            shell.presentation.workspace,
            pages::WorkspaceView::Page(pages::Page::Mixer),
            "node_search hidden behind the Plugins tab must not swallow ctrl-2"
        );
    });
    finish_service(runtime);
}
