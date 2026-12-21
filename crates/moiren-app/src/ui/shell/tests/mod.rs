// Shared imports and fixtures for the shell UI tests.
use super::{
    Density, PageCell, ServiceRuntime, StudioShell, UiState, actions, bind_graph_history_shortcuts,
    desktop, pages, settings, theme,
};
use crate::ui::shell::test_harness::{
    finish_service, initial_projection, settle_panels, shell_with_state, spawn_service, test_shell,
    wait_for, wait_until,
};
use gpui_kit::test::TestWindowExt;
use gpui_kit::{AppContext, point, px, size};
use std::time::Duration;

mod poll;
mod preferences;
#[path = "settings.rs"]
mod settings_cases;
mod statusbar;
mod undo;

/// A running session whose fake backend keeps publishing full-scale windows:
/// every pump drains a fresh overloading window, exactly the state a user is
/// in when they click a lit clip lamp.
fn clipping_session(
    cx: &mut gpui_kit::TestAppContext,
) -> (
    gpui_kit::Entity<UiState>,
    ServiceRuntime,
    moiren_core::graph::NodeId,
) {
    use crate::service::{AppRequest, InputSelection, ManagedDriver, SessionPhase, SessionSpec};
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
    let state = cx.new(|_| UiState::new(handle, snapshot));
    (state, runtime, node)
}

/// One published window painted into the frame: the meter pump and the hot
/// layer run off the frame, so the latch's re-evaluation needs a frame with a
/// new window behind it.
fn pump_frame(cx: &mut gpui_kit::VisualTestContext) {
    std::thread::sleep(Duration::from_millis(20));
    cx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
    });
}

/// The tray flyout's clip lamp: clicking the meter clears the latch while
/// full-scale windows keep arriving, and the press stays on the meter — the
/// fader beside it keeps its wheel, drag, and double-click to itself, so a
/// press on the fader never resets a clip.
#[gpui_kit::test]
fn tray_flyout_meter_click_clears_the_clip_latch_while_the_signal_keeps_clipping(
    cx: &mut gpui_kit::TestAppContext,
) {
    use crate::ui::shell::tray_mixer::TrayMixer;
    use gpui_kit::{Modifiers, MouseButton, SharedString, point};
    let (state, runtime, node) = clipping_session(cx);
    let (flyout, cx) = cx.add_window_view(|window, cx| TrayMixer::new(state, None, window, cx));
    cx.update(|window, _| window.resize(size(px(360.), px(372.))));
    cx.update(|window, cx| window.render_frame(cx));
    let clips = |cx: &mut gpui_kit::VisualTestContext| {
        flyout.read_with(cx, |flyout, cx| {
            flyout.state().read(cx).node_meters.clips(node)
        })
    };
    wait_until(Duration::from_secs(3), || {
        pump_frame(cx);
        clips(cx).iter().any(|clip| *clip)
    });
    let meter = cx.update(|window, _| {
        window
            .find(SharedString::from(format!("tray-meter-{node:?}")))
            .bounds()
    });
    // A press on the fader must not clear the latch.
    let row = cx.update(|window, _| {
        window
            .find(SharedString::from(format!("tray-strip-levels-{node:?}")))
            .bounds()
    });
    let on_fader = point(row.left() + px(8.), row.center().y);
    cx.simulate_mouse_down(on_fader, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(on_fader, MouseButton::Left, Modifiers::default());
    assert!(
        clips(cx).iter().any(|clip| *clip),
        "a press on the fader must leave the clip latch alone"
    );
    // The meter's own press, repeated like a user clicking a stubborn lamp,
    // clears the latch and keeps it out while the signal still overloads.
    cx.simulate_mouse_move(meter.center(), None, Modifiers::default());
    for click in 1..=2 {
        cx.simulate_mouse_down(meter.center(), MouseButton::Left, Modifiers::default());
        assert_eq!(
            clips(cx),
            [false, false],
            "meter press {click} must clear the clip latch"
        );
        cx.simulate_mouse_up(meter.center(), MouseButton::Left, Modifiers::default());
        pump_frame(cx);
    }
    assert_eq!(
        clips(cx),
        [false, false],
        "the latch must stay out while the signal keeps overloading"
    );
    finish_service(runtime);
}

/// The inspector's clip lamp: the selected node's meter in the sidebar is a
/// meter surface too, so a press on it clears the latch and keeps it out
/// while the signal keeps overloading.
#[gpui_kit::test]
fn inspector_meter_click_clears_the_clip_latch_while_the_signal_keeps_clipping(
    cx: &mut gpui_kit::TestAppContext,
) {
    use gpui_kit::{Modifiers, MouseButton, SharedString};
    let (state, runtime, node) = clipping_session(cx);
    let (view, cx) = shell_with_state(cx, state);
    cx.simulate_resize(size(px(1600.), px(1000.)));
    view.update(cx, |shell, cx| {
        shell.selection.node = Some(node);
        shell.chrome.inspector_open = true;
        shell.set_page(pages::Page::Graph, cx);
        shell.metering.node_meter_points.borrow_mut().clear();
        cx.notify();
    });
    let clips = |cx: &mut gpui_kit::VisualTestContext| {
        view.read_with(cx, |shell, cx| shell.state.read(cx).node_meters.clips(node))
    };
    let meter_id = SharedString::from(format!("inspector-meter-{node:?}"));
    wait_until(Duration::from_secs(3), || {
        settle_panels(cx);
        clips(cx).iter().any(|clip| *clip)
    });
    let meter = cx.update(|window, _| window.find(meter_id.clone()).bounds());
    cx.simulate_mouse_move(meter.center(), None, Modifiers::default());
    cx.simulate_mouse_down(meter.center(), MouseButton::Left, Modifiers::default());
    assert_eq!(
        clips(cx),
        [false, false],
        "the inspector meter press must clear the clip latch"
    );
    cx.simulate_mouse_up(meter.center(), MouseButton::Left, Modifiers::default());
    for frame in 0..3 {
        pump_frame(cx);
        assert_eq!(
            clips(cx),
            [false, false],
            "the latch must stay out on frame {frame} of a still-overloading signal"
        );
    }
    finish_service(runtime);
}

/// The control pump hands a published snapshot to the UI as soon as the
/// service publishes it, not on its next timer tick (design 22 D7). The test
/// executor never fires the pump's 33 ms timer unless its clock is advanced,
/// so the snapshot below can only reach the state through the publish wake —
/// the path that made every toggle and checkbox wait up to a whole tick.
/// The test thread plays the service (a real service thread waking the pump
/// would trip the test scheduler's determinism check).
#[gpui_kit::test]
fn the_pump_delivers_a_publish_without_waiting_for_its_timer(cx: &mut gpui_kit::TestAppContext) {
    let (handle, mailbox) = crate::service::ServiceMailbox::new(std::thread::current());
    let initial = handle.try_snapshot().expect("initial snapshot");
    let state = cx.new(|_| UiState::new(handle.clone(), initial.clone()));
    let (view, cx) = shell_with_state(cx, state);
    view.update(cx, |shell, cx| shell.spawn_poll(cx));
    cx.run_until_parked();
    let mut published = (*initial).clone();
    published.elapsed = Duration::from_secs(7);
    mailbox.publish(published);
    cx.run_until_parked();
    view.read_with(cx, |shell, cx| {
        assert_eq!(
            shell.state.read(cx).snapshot.elapsed,
            Duration::from_secs(7),
            "the publish reached the UI without the pump's timer firing"
        );
    });
}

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

/// A desktop-owned main window over the mailbox service, which publishes
/// nothing unless a test does, so a poll tick's notify decision is the
/// visibility reconcile's alone. Hide-to-tray only exists with a tray, and a
/// tray means explicit quit, so closing the window must not quit the app.
/// The production shell `show_window` builds carries the developer's real
/// preference and autosave paths; a test must never write them (AS-2/AS-3).
/// The shell comes back weak so no test is itself what keeps it alive.
fn desktop_window(
    cx: &mut gpui_kit::TestAppContext,
) -> (
    gpui_kit::Entity<super::desktop::Desktop>,
    gpui_kit::WeakEntity<StudioShell>,
    gpui_kit::AnyWindowHandle,
    crate::service::ServiceMailbox,
) {
    cx.update(gpui_kit::init);
    let (handle, mailbox) = crate::service::ServiceMailbox::new(std::thread::current());
    let initial = handle.try_snapshot().expect("initial snapshot");
    let state = cx.new(|_| UiState::new(handle.clone(), initial));
    let desktop = cx.new(|cx| super::desktop::Desktop::new(state, None, cx));
    cx.update(|cx| cx.set_quit_mode(gpui_kit::QuitMode::Explicit));
    cx.update(|cx| {
        desktop.update(cx, |desktop, cx| {
            desktop.state_path = None;
            desktop.saved = crate::project::WindowState::default();
            desktop.saved.width = 1024.0;
            desktop.show_window(cx).unwrap();
        });
    });
    let shell = cx.update(|cx| desktop.read(cx).shell.clone().unwrap());
    shell
        .update(cx, |shell, _| {
            shell.preferences.path = None;
            shell.autosave.path = None;
        })
        .unwrap();
    (desktop, shell, cx.windows()[0], mailbox)
}

/// One cached-path frame of `window`: the animation callbacks run, then the
/// notified views re-render and the unnotified cached subtrees replay. Never
/// `render_frame`, which refreshes the whole window and rebuilds every panel
/// regardless of the caches.
fn cached_frame(window: gpui_kit::AnyWindowHandle, cx: &mut gpui_kit::TestAppContext) {
    cx.update(|cx| {
        window
            .update(cx, |_, window, cx| {
                window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
            })
            .unwrap()
    })
}

/// Lets the panel-width springs run out, then burns the one rebuild the
/// spring-wrapped sidebar hosts take on the first shell notification after a
/// full build, so the counters below start from the settled cache (the
/// sidebar cache tests' `settle_spring` / `burn_in`).
fn settle(
    shell: &gpui_kit::Entity<StudioShell>,
    window: gpui_kit::AnyWindowHandle,
    cx: &mut gpui_kit::TestAppContext,
) {
    std::thread::sleep(Duration::from_millis(900));
    cached_frame(window, cx);
    shell.update(cx, |_, cx| cx.notify());
    cached_frame(window, cx);
}

/// Counts the shell's notifications: the repaint requests a heal must make
/// and an idle tick must not.
fn notify_counter(
    shell: &gpui_kit::Entity<StudioShell>,
    cx: &mut gpui_kit::TestAppContext,
) -> std::rc::Rc<std::cell::Cell<usize>> {
    let count = std::rc::Rc::new(std::cell::Cell::new(0));
    let counter = count.clone();
    cx.update(|cx| {
        cx.observe(shell, move |_, _| counter.set(counter.get() + 1))
            .detach();
    });
    count
}

/// The rebuild counts of the graph page controls and the two sidebar panels:
/// the repaint evidence pairs with them, so a heal must leave them flat.
#[derive(Debug, PartialEq, Eq)]
struct Rebuilds {
    graph_controls: usize,
    inspector: usize,
    library: usize,
}

fn rebuilds(shell: &gpui_kit::Entity<StudioShell>, cx: &mut gpui_kit::TestAppContext) -> Rebuilds {
    shell.read_with(cx, |shell, cx| Rebuilds {
        graph_controls: shell.graph_view.controls.read(cx).rebuild_count(),
        inspector: shell.inspector.panel.read(cx).rebuild_count(),
        library: shell.library.panel.read(cx).rebuild_count(),
    })
}

fn visible(shell: &gpui_kit::Entity<StudioShell>, cx: &mut gpui_kit::TestAppContext) -> bool {
    shell.read_with(cx, |shell, _| shell.presentation.visible)
}

fn tick(desktop: &gpui_kit::Entity<super::desktop::Desktop>, cx: &mut gpui_kit::TestAppContext) {
    desktop.update(cx, |desktop, cx| desktop.poll(cx));
}
