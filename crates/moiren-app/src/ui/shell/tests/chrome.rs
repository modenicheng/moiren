use super::*;

#[gpui_kit::test]
fn toolbar_reserves_draggable_space_outside_interactive_controls(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (_view, cx, runtime) = test_shell(cx);
    cx.update(|window, cx| {
        window.resize(gpui_kit::size(px(1440.0), px(900.0)));
        window.render_frame(cx);
        for id in ["titlebar-drag-leading", "titlebar-drag-trailing"] {
            let region = window.find(id);
            assert!(region.visible());
            assert!(region.bounds().size.width >= px(20.0));
        }
        window.click("tab-mixer", cx);
        window.render_frame(cx);
        assert!(window.find("tab-mixer").visible());
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn close_releases_window_view_and_reopens_presentation_without_stopping_service(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(gpui_kit::init);
    let runtime = spawn_service();
    let recovery = std::env::temp_dir().join(format!(
        "moiren-close-recovery-{}-{}.json",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
    ));
    let handle = runtime.handle();
    let snapshot = initial_projection(&handle);
    let state = cx.new(|_| UiState::new(handle.clone(), snapshot));
    let desktop = cx.new(|cx| super::desktop::Desktop::new(state.clone(), None, cx));
    cx.update(|cx| {
        desktop.update(cx, |desktop, cx| {
            desktop.state_path = None;
            desktop.saved = crate::project::WindowState::default();
            desktop.saved.width = 1024.0;
            desktop.show_window(cx).unwrap();
        });
    });
    let window = cx.windows()[0];
    cx.update(|cx| {
        window
            .update(cx, |_, window, cx| window.render_frame(cx))
            .unwrap()
    });
    let weak = cx.update(|cx| {
        let weak = desktop.read(cx).shell.clone().unwrap();
        let test_node = state.read(cx).snapshot.graph.graph.nodes()[0].id();
        weak.update(cx, |shell, _| {
            shell.preferences.path = None;
            shell.autosave.path = Some(recovery.clone());
            shell.presentation.workspace = pages::WorkspaceView::Page(pages::Page::Mixer);
            shell.graph_view.camera.pan_x = 84.0;
            shell.chrome.sidebar_open = true;
            shell.chrome.inspector_open = true;
            shell.devices.device_tab = super::devices::DeviceTab::Inputs;
            shell.devices.selected_device = Some("selected-input".into());
            shell
                .graph_view
                .node_positions
                .insert(test_node, (12.0, 34.0));
            shell.project_io.name = "Keep candidate".into();
            shell.mixer.presentation.order.reverse();
        })
        .unwrap();
        window
            .update(cx, |_, window, cx| {
                weak.update(cx, |shell, cx| shell.close_window(window, cx))
                    .unwrap();
            })
            .unwrap();
        weak
    });
    cx.run_until_parked();
    assert!(cx.windows().is_empty());
    assert!(
        weak.upgrade().is_none(),
        "closed shell must not be retained"
    );
    let saved = crate::project::load_autosave_at(&recovery)
        .expect("closing the last studio window queues dirty work for recovery");
    assert_eq!(saved.layout.camera_x, 84.0);
    std::fs::remove_file(recovery).unwrap();
    cx.update(|cx| {
        assert_ne!(
            state.read(cx).snapshot.phase,
            crate::service::SessionPhase::Exited
        );
        desktop.update(cx, |desktop, cx| desktop.show_window(cx).unwrap());
        let reopened = desktop.read(cx).shell.clone().unwrap();
        cx.windows()[0]
            .update(cx, |_, window, cx| window.render_frame(cx))
            .unwrap();
        reopened
            .update(cx, |shell, cx| {
                shell.preferences.path = None;
                shell.autosave.path = None;
                let test_node = state.read(cx).snapshot.graph.graph.nodes()[0].id();
                assert_eq!(shell.presentation.page(), pages::Page::Mixer);
                assert_eq!(shell.graph_view.camera.pan_x, 84.0);
                assert_eq!(
                    shell.graph_view.node_positions.get(&test_node),
                    Some(&(12.0, 34.0))
                );
                assert_eq!(shell.project_io.name, "Keep candidate");
                assert!(
                    shell.chrome.sidebar_open && shell.chrome.inspector_open,
                    "reopen must preserve manually opened compact drawers"
                );
                assert!(matches!(
                    shell.devices.device_tab,
                    super::devices::DeviceTab::Inputs
                ));
                assert_eq!(
                    shell.devices.selected_device.as_deref(),
                    Some("selected-input")
                );
            })
            .unwrap();
    });
    assert_eq!(cx.windows().len(), 1);
    finish_service(runtime);
}

/// The narrow-window adaptation is enter-only (design 21 §2): crossing
/// below [`theme::NARROW_WINDOW_BREAKPOINT`] collapses the side panels, but growing
/// back above it must leave them exactly as the compact session left them.
/// The old transition also force-restored `sidebar_open`/`inspector_open` on
/// exit, reopening panels the user had closed — before shrinking, or while
/// compact — and re-clobbering both flags on every rapid crossing.
#[gpui_kit::test]
fn compact_breakpoint_collapses_on_enter_and_exit_leaves_panels_alone(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime) = test_shell(cx);
    // `simulate_resize` drives the real viewport-size callback the shell's
    // breakpoint check reads; the harness `window.resize` only moves bounds.
    cx.simulate_resize(gpui_kit::size(px(1440.), px(900.)));
    cx.update(|window, cx| window.render_frame(cx));
    view.update(cx, |shell, _| {
        assert!(!shell.chrome.compact, "1440 sits above the breakpoint");
        assert!(shell.chrome.sidebar_open && shell.chrome.inspector_open);
    });
    // Entering compact collapses both panels.
    cx.simulate_resize(gpui_kit::size(px(1024.), px(720.)));
    cx.update(|window, cx| window.render_frame(cx));
    view.update(cx, |shell, _| {
        assert!(shell.chrome.compact, "1024 sits below the breakpoint");
        assert!(!shell.chrome.sidebar_open && !shell.chrome.inspector_open);
    });
    // Leaving compact restores nothing: the panels stay closed.
    cx.simulate_resize(gpui_kit::size(px(1440.), px(900.)));
    cx.update(|window, cx| window.render_frame(cx));
    view.update(cx, |shell, _| {
        assert!(!shell.chrome.compact);
        assert!(
            !shell.chrome.sidebar_open && !shell.chrome.inspector_open,
            "the exit transition must not force the panels open"
        );
    });
    // A second entry re-applies the collapse, and a user arrangement made
    // while compact (the rail handle re-opens the library, the inspector
    // stays shut) survives the next exit unchanged.
    cx.simulate_resize(gpui_kit::size(px(1024.), px(720.)));
    cx.update(|window, cx| window.render_frame(cx));
    view.update(cx, |shell, _| {
        assert!(shell.chrome.compact);
        assert!(!shell.chrome.sidebar_open && !shell.chrome.inspector_open);
        shell.chrome.sidebar_open = true;
    });
    cx.simulate_resize(gpui_kit::size(px(1440.), px(900.)));
    cx.update(|window, cx| window.render_frame(cx));
    view.update(cx, |shell, _| {
        assert!(!shell.chrome.compact);
        assert!(
            shell.chrome.sidebar_open,
            "the user-opened library stays open"
        );
        assert!(
            !shell.chrome.inspector_open,
            "the closed inspector stays closed"
        );
    });
    finish_service(runtime);
}

/// The engine's start/stop control lives in the status bar's engine panel;
/// the toolbar keeps only navigation, settings and the window controls.
#[gpui_kit::test]
fn the_toolbar_carries_no_transport_button(cx: &mut gpui_kit::TestAppContext) {
    let (_view, cx, runtime) = test_shell(cx);
    cx.update(|window, cx| {
        window.resize(gpui_kit::size(px(1440.0), px(900.0)));
        window.render_frame(cx);
        assert!(window.try_find("transport").is_none());
        assert!(window.find("open-settings").visible());
        for id in ["titlebar-drag-leading", "titlebar-drag-trailing"] {
            assert!(window.find(id).bounds().size.width >= px(20.0));
        }
    });
    finish_service(runtime);
}
