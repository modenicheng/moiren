//! Sidebar cache tests (design 17 hazard 6): rebuild counters pair with
//! paint-output checks, never with the root's per-frame render count.

use std::time::Duration;

use super::StudioShell;
use crate::service::{AppRequest, GraphEdit};
use crate::ui::shell::test_harness::{
    cached_frame, finish_service, settle_panels, test_shell, wait_until,
};
use gpui_kit::test::TestWindowExt;
use gpui_kit::{Entity, SharedString, TestAppContext, VisualTestContext, size};

fn inspector_rebuilds(view: &Entity<StudioShell>, cx: &mut VisualTestContext) -> usize {
    view.read_with(cx, |shell, cx| {
        shell.inspector.read(cx).panel.read(cx).rebuild_count()
    })
}

fn library_rebuilds(view: &Entity<StudioShell>, cx: &mut VisualTestContext) -> usize {
    view.read_with(cx, |shell, cx| shell.library.panel.read(cx).rebuild_count())
}

fn rail_rebuilds(view: &Entity<StudioShell>, cx: &mut VisualTestContext) -> usize {
    view.read_with(cx, |shell, cx| {
        shell.library.rail_panel.read(cx).rebuild_count()
    })
}

/// Opens the shell on the settled graph page with the library expanded.
fn open_graph_page(cx: &mut VisualTestContext) {
    cx.simulate_resize(size(gpui_kit::px(1440.), gpui_kit::px(900.)));
    cx.update(|window, cx| window.render_frame(cx));
    settle_panels(cx);
}

/// Lets a panel-width spring run out without `render_frame`, which refreshes
/// the whole window and would rebuild every panel regardless of the caches.
/// The spring notifies through replaying caches, exactly as on screen.
fn settle_spring(cx: &mut VisualTestContext) {
    std::thread::sleep(Duration::from_millis(900));
    for _ in 0..3 {
        cached_frame(cx);
    }
}

/// The first shell notification after a window refresh rebuilds the
/// spring-wrapped sidebar hosts once (gpui-fast retained-frame bookkeeping);
/// every later notification holds. Burn that single rebuild off so the
/// measurements below start from the settled cache.
fn burn_in(
    view: &Entity<StudioShell>,
    rebuilds: impl Fn(&mut VisualTestContext) -> usize,
    cx: &mut VisualTestContext,
) {
    for _ in 0..3 {
        let stable = rebuilds(cx);
        view.update(cx, |_, cx| cx.notify());
        cached_frame(cx);
        if rebuilds(cx) == stable {
            return;
        }
    }
}

fn select_first_node(view: &Entity<StudioShell>, cx: &mut VisualTestContext) {
    view.update(cx, |shell, cx| {
        shell.selection.node = Some(shell.state.read(cx).snapshot.graph.graph.nodes()[0].id());
        cx.notify();
    });
    cached_frame(cx);
}

#[gpui_kit::test]
fn eq_view_controls_rebuild_one_plate_without_dispatching_project_edits(cx: &mut TestAppContext) {
    use crate::ui::monitoring::{SpectrumPeakHold, SpectrumSmoothing};
    use crate::ui::shell::test_harness::wait_for;
    use moiren_core::graph::NodeKind;
    let (view, cx, runtime) = test_shell(cx);
    open_graph_page(cx);
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::EditGraph(GraphEdit::AddNode {
                kind: NodeKind::Eq,
                channels: 2,
            }));
        })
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
                .find(|n| n.kind() == NodeKind::Eq)
                .map(|n| n.id())
        })
    });
    let requests = view.update(cx, |shell, cx| {
        shell.selection.node = Some(eq);
        cx.notify();
        shell.state.read(cx).dispatched.len()
    });
    cached_frame(cx);
    let plate =
        |cx: &mut VisualTestContext| cx.update(|window, _| window.find("eq-editor").bounds().size);
    let normal = plate(cx);
    for control in ["spectrum-average-1", "spectrum-peak-hold", "eq-expand"] {
        cx.update(|window, cx| window.click(control, cx));
        cached_frame(cx);
    }
    settle_spring(cx);
    let wide = plate(cx);
    assert!(
        wide.width > normal.width && wide.height > normal.height,
        "{normal:?} → {wide:?}"
    );
    view.read_with(cx, |shell, cx| {
        let state = shell.state.read(cx);
        assert_eq!(
            state.node_spectra.options().smoothing,
            SpectrumSmoothing::Light
        );
        assert_eq!(state.node_spectra.options().peak_hold, SpectrumPeakHold::On);
        assert_eq!(
            shell
                .inspector
                .read(cx)
                .plots
                .read()
                .unwrap()
                .iter()
                .count(),
            1
        );
        assert_eq!(state.dispatched.len(), requests);
    });
    cx.simulate_keystrokes("escape");
    settle_spring(cx);
    assert_eq!(plate(cx), normal);
    finish_service(runtime);
}

#[gpui_kit::test]
fn inspector_sections_open_independently_and_respond_to_enter(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    open_graph_page(cx);
    select_first_node(&view, cx);
    let meter = view.read_with(cx, |shell, _| {
        SharedString::from(format!(
            "inspector-meter-{:?}",
            shell.selection.node.unwrap()
        ))
    });
    let contents = |cx: &mut VisualTestContext| {
        cx.update(|window, _| {
            (
                window.try_find(meter.clone()).is_some(),
                window.try_find("node-observation-status").is_some(),
            )
        })
    };
    assert_eq!(contents(cx), (true, true));

    cx.update(|window, cx| window.click("inspector-channel-strip-toggle", cx));
    cached_frame(cx);
    assert_eq!(contents(cx), (false, true));

    cx.update(|window, cx| window.click("inspector-observation-toggle", cx));
    cached_frame(cx);
    assert_eq!(contents(cx), (false, false));

    use gpui_kit::{KeyDownEvent, KeyUpEvent, Keystroke};
    let keystroke = Keystroke::parse("enter").unwrap();
    cx.simulate_event(KeyDownEvent {
        keystroke: keystroke.clone(),
        is_held: false,
        prefer_character_input: false,
    });
    cx.simulate_event(KeyUpEvent { keystroke });
    cached_frame(cx);
    assert_eq!(contents(cx), (false, true));

    cx.update(|window, cx| window.click("inspector-channel-strip-toggle", cx));
    cached_frame(cx);
    assert_eq!(contents(cx), (true, true));
    finish_service(runtime);
}

/// The project name is shell state the inspector never renders: the edit plus
/// its notifications must leave the inspector on its cached paint. Selecting
/// a node afterwards is a key input and must repaint exactly once.
#[gpui_kit::test]
fn inspector_panel_stays_cached_across_key_neutral_shell_notifications(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    open_graph_page(cx);
    assert!(cx.update(|window, _| window.find("inspector-empty").visible()));
    let empty = cx.update(|window, _| window.find("inspector-empty").bounds());
    let before = inspector_rebuilds(&view, cx);

    view.update(cx, |shell, cx| {
        shell.project_io.name = "Probe project".into();
        cx.notify();
    });
    cached_frame(cx);
    assert_eq!(
        inspector_rebuilds(&view, cx),
        before,
        "a project-name edit must not reach the inspector"
    );
    assert_eq!(
        cx.update(|window, _| window.find("inspector-empty").bounds()),
        empty,
        "the cached paint must not move"
    );

    view.update(cx, |_, cx| cx.notify());
    cached_frame(cx);
    assert_eq!(
        inspector_rebuilds(&view, cx),
        before,
        "a key-neutral notification must replay the cached paint"
    );

    select_first_node(&view, cx);
    assert_eq!(
        inspector_rebuilds(&view, cx),
        before + 1,
        "the selection edit must rebuild the inspector exactly once"
    );
    assert!(
        cx.update(|window, _| window.try_find("inspector-empty").is_none()),
        "the node editor must replace the empty state"
    );
    assert!(cx.update(|window, _| window.find("node-name-display").visible()));
    finish_service(runtime);
}

#[gpui_kit::test]
fn compact_right_handle_closing_inspector_preserves_sidebar(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(gpui_kit::px(1024.), gpui_kit::px(720.)));
    view.update(cx, |shell, cx| {
        shell.chrome.compact = true;
        shell.chrome.sidebar_open = true;
        shell.chrome.inspector_open = true;
        cx.notify();
    });
    settle_panels(cx);
    cx.update(|window, cx| window.click("inspector-toggle", cx));
    cx.update(|window, cx| window.render_frame(cx));
    view.read_with(cx, |shell, _| {
        assert!(!shell.chrome.inspector_open);
        assert!(
            shell.chrome.sidebar_open,
            "closing the inspector on a compact window must not collapse the sidebar"
        );
    });
    finish_service(runtime);
}
/// Matrix (a held node keeps the node inspector) and switches to the device
/// inspector on Devices, so a page switch with a selection held repaints the
/// inspector on that notification alone.
#[gpui_kit::test]
fn inspector_panel_follows_the_active_page_with_a_selection_held(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    open_graph_page(cx);
    select_first_node(&view, cx);
    assert!(cx.update(|window, _| window.find("node-name-display").visible()));
    let before = inspector_rebuilds(&view, cx);

    view.update(cx, |shell, cx| {
        shell.presentation.workspace =
            crate::ui::pages::WorkspaceView::Page(crate::ui::pages::Page::Matrix);
        cx.notify();
    });
    cached_frame(cx);
    assert_eq!(
        inspector_rebuilds(&view, cx),
        before + 1,
        "the page switch must repaint the inspector exactly once"
    );
    assert!(
        cx.update(|window, _| window.find("node-name-display").visible()),
        "holding a node across a switch to Matrix must keep the node inspector"
    );

    let before_devices = inspector_rebuilds(&view, cx);
    view.update(cx, |shell, cx| {
        shell.presentation.workspace =
            crate::ui::pages::WorkspaceView::Page(crate::ui::pages::Page::Devices);
        cx.notify();
    });
    cached_frame(cx);
    assert_eq!(
        inspector_rebuilds(&view, cx),
        before_devices + 1,
        "switching to Devices must repaint the inspector once"
    );
    assert!(
        cx.update(|window, _| window.try_find("node-name-display").is_none()),
        "the graph node editor must not survive a switch to Devices"
    );
    finish_service(runtime);
}

/// The library must ride on its key alone: shell notifications that move no
/// key input — the poll-tick shape — replay its cached paint, while a publish
/// that adds a session node repaints the list exactly once.
#[gpui_kit::test]
fn library_panel_stays_cached_across_key_neutral_shell_notifications(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    open_graph_page(cx);
    assert!(cx.update(|window, _| window.find("session-io-panel").visible()));
    let scroll = cx.update(|window, _| window.find("node-library-scroll").bounds());
    burn_in(&view, |cx| library_rebuilds(&view, cx), cx);
    let before = library_rebuilds(&view, cx);

    for _ in 0..2 {
        view.update(cx, |_, cx| cx.notify());
        cached_frame(cx);
    }
    assert_eq!(
        library_rebuilds(&view, cx),
        before,
        "key-neutral notifications must not reach the library panel"
    );
    assert_eq!(
        cx.update(|window, _| window.find("node-library-scroll").bounds()),
        scroll,
        "the cached paint must not move"
    );
    finish_service(runtime);
}

fn session_node_ids(
    shell: &StudioShell,
    cx: &mut gpui_kit::App,
) -> Vec<moiren_core::graph::NodeId> {
    shell
        .state
        .read(cx)
        .snapshot
        .graph
        .nodes
        .iter()
        .map(|node| node.id)
        .collect()
}

#[gpui_kit::test]
fn library_scrollbar_overlay_matches_scroll_viewport_bounds(cx: &mut TestAppContext) {
    use gpui_kit::px;
    let (view, cx, runtime) = test_shell(cx);
    open_graph_page(cx);
    cx.update(|window, cx| {
        window.resize(size(px(1440.), px(640.)));
        window.render_frame(cx);
        window.render_frame(cx);
    });
    view.update(cx, |_, cx| cx.notify());
    cx.update(|window, cx| window.render_frame(cx));
    cx.update(|window, _| {
        assert!(
            window.try_find("session-node-list").is_none(),
            "session node list should be removed from the library"
        );
        let panel = window.find("session-io-panel").bounds();
        let scroll = window.find("node-library-scroll").bounds();
        let bar = window.find("scrollbar-node-library").bounds();
        assert!(
            (bar.top() - scroll.top()).abs() <= px(1.)
                && (bar.bottom() - scroll.bottom()).abs() <= px(1.)
                && (bar.size.height - scroll.size.height).abs() <= px(1.),
            "overlay scrollbar {bar:?} must match scroll viewport {scroll:?}"
        );
        assert!(
            bar.size.height < panel.size.height,
            "overlay scrollbar {bar:?} must be shorter than full panel {panel:?}"
        );
    });
    finish_service(runtime);
}

fn many_plugins_library(count: usize) -> crate::service::PluginLibrary {
    use moiren_plugins::{
        sandbox::{SandboxDescriptor, SandboxReport},
        spec::{PluginBusLayout, PluginDescriptor, PluginFormat},
    };
    let descriptors: Vec<_> = (0..count)
        .map(|index| SandboxDescriptor {
            descriptor: PluginDescriptor {
                format: PluginFormat::Vst3,
                path: "fixtures/picker.vst3".into(),
                id: format!("org.moiren.scrollbar-{index:03}"),
                name: format!("Plugin {index:03}"),
                vendor: "Moiren".into(),
                version: "1".into(),
                input_channels: 2,
                output_channels: 2,
                is_synth: false,
                has_editor: index % 2 == 0,
                categories: Vec::new(),
                buses: PluginBusLayout::default(),
            },
            parameters: Vec::new(),
            latency_frames: 0,
            presets: Vec::new(),
        })
        .collect();
    crate::service::PluginLibrary::from_sandbox_report(SandboxReport {
        descriptors,
        failures: Vec::new(),
    })
}

#[gpui_kit::test]
fn plugin_library_scrollbar_overlay_matches_scroll_viewport_bounds(cx: &mut TestAppContext) {
    use crate::ui::shell::sidebar::LibraryTab;
    use crate::ui::shell::test_harness::test_shell_with;
    use gpui_kit::px;

    let mut context = crate::service::ServiceContext::default();
    context.replace_plugins(many_plugins_library(100));
    let (view, cx, runtime) = test_shell_with(cx, context);
    open_graph_page(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(640.))));
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = true;
        shell.library.tab = LibraryTab::Plugins;
        cx.notify();
    });
    settle_spring(cx);
    cx.update(|window, _| {
        let panel = window.find("session-io-panel").bounds();
        let tabs = window.find("library-tabs").bounds();
        let search = window.find("plugin-search").bounds();
        let scroll = window.find("plugin-library-scroll").bounds();
        let bar = window.find("scrollbar-plugin-browser").bounds();
        assert!(
            (bar.top() - scroll.top()).abs() <= px(1.)
                && (bar.bottom() - scroll.bottom()).abs() <= px(1.)
                && (bar.size.height - scroll.size.height).abs() <= px(1.),
            "plugin overlay scrollbar {bar:?} must match scroll viewport {scroll:?}"
        );
        assert!(
            bar.top() >= tabs.bottom() && bar.top() >= search.bottom(),
            "plugin overlay scrollbar {bar:?} must stay below tabs {tabs:?} and search {search:?}"
        );
        assert!(
            bar.size.height < panel.size.height,
            "plugin overlay scrollbar {bar:?} must be shorter than full panel {panel:?}"
        );
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn plugin_library_popovers_open_and_dismiss_without_rebuilding_cached_list(
    cx: &mut TestAppContext,
) {
    use crate::ui::shell::sidebar::LibraryTab;
    use crate::ui::shell::test_harness::test_shell_with;

    let mut context = crate::service::ServiceContext::default();
    context.replace_plugins(many_plugins_library(12));
    let (view, cx, runtime) = test_shell_with(cx, context);
    open_graph_page(cx);
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = true;
        shell.library.tab = LibraryTab::Plugins;
        cx.notify();
    });
    settle_spring(cx);
    burn_in(&view, |cx| library_rebuilds(&view, cx), cx);
    let before = library_rebuilds(&view, cx);
    let anchor = gpui_kit::Bounds::new(
        gpui_kit::point(gpui_kit::px(16.), gpui_kit::px(80.)),
        size(gpui_kit::px(28.), gpui_kit::px(28.)),
    );

    view.update(cx, |shell, cx| {
        shell.library.popover = Some(crate::ui::shell::sidebar::LibraryPopover::Filter { anchor });
        cx.notify();
    });
    cached_frame(cx);
    assert!(cx.update(|window, _| window.find("plugin-filter-popover").visible()));
    assert_eq!(
        library_rebuilds(&view, cx),
        before,
        "opening the filter popover must not rebuild the cached plugin list"
    );

    view.update(cx, |shell, cx| {
        shell.library.popover = None;
        cx.notify();
    });
    cached_frame(cx);
    assert!(cx.update(|window, _| window.try_find("plugin-filter-popover").is_none()));
    assert_eq!(library_rebuilds(&view, cx), before);

    view.update(cx, |shell, cx| {
        shell.library.popover = Some(crate::ui::shell::sidebar::LibraryPopover::More { anchor });
        cx.notify();
    });
    cached_frame(cx);
    assert!(cx.update(|window, _| window.find("plugin-more-menu").visible()));
    assert_eq!(
        library_rebuilds(&view, cx),
        before,
        "opening the more menu must not rebuild the cached plugin list"
    );

    view.update(cx, |shell, cx| {
        shell.library.popover = None;
        cx.notify();
    });
    cached_frame(cx);
    assert!(cx.update(|window, _| window.try_find("plugin-more-menu").is_none()));
    assert_eq!(library_rebuilds(&view, cx), before);

    finish_service(runtime);
}

/// The rail is a sibling of `GraphPanel` (never nested inside it), so it
/// rides strictly on `LibraryRailKey` (`pending_spawn`, `compact`,
/// `rail_scroll`): key-neutral notifications and graph publishes that move no
/// rail input replay its cached paint, while a real rail-key change rebuilds
/// it once.
#[gpui_kit::test]
fn library_rail_replays_key_neutral_notifications_and_rebuilds_on_a_publish(
    cx: &mut TestAppContext,
) {
    use moiren_core::graph::NodeKind;
    let (view, cx, runtime) = test_shell(cx);
    open_graph_page(cx);
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        cx.notify();
    });
    settle_spring(cx);
    assert!(cx.update(|window, _| window.find("library-rail").visible()));
    let rail = cx.update(|window, _| window.find("library-rail").bounds());
    burn_in(&view, |cx| rail_rebuilds(&view, cx), cx);
    let before = rail_rebuilds(&view, cx);

    for _ in 0..2 {
        view.update(cx, |_, cx| cx.notify());
        cached_frame(cx);
    }
    assert_eq!(
        rail_rebuilds(&view, cx),
        before,
        "key-neutral notifications must not reach the rail"
    );
    assert_eq!(
        cx.update(|window, _| window.find("library-rail").bounds()),
        rail,
        "the cached paint must not move"
    );

    let known = view.update(cx, |shell, cx| session_node_ids(shell, cx));
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::EditGraph(GraphEdit::AddNode {
                kind: NodeKind::Eq,
                channels: 2,
            }));
        });
    });
    wait_until(Duration::from_secs(2), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell.state.read(cx).snapshot.graph.nodes.len() == known.len() + 1
        })
    });
    view.update(cx, |_, cx| cx.notify());
    cached_frame(cx);
    assert_eq!(
        rail_rebuilds(&view, cx),
        before,
        "a graph publish that changes no LibraryRailKey input must not rebuild the hoisted rail"
    );
    assert_eq!(
        cx.update(|window, _| window.find("library-rail").bounds()),
        rail,
        "a publish that moves no rail pixel must keep the icon column in place"
    );
    view.update(cx, |shell, cx| {
        shell.chrome.compact = !shell.chrome.compact;
        cx.notify();
    });
    cached_frame(cx);
    assert_eq!(
        rail_rebuilds(&view, cx),
        before + 1,
        "changing a LibraryRailKey input must rebuild the rail exactly once"
    );
    finish_service(runtime);
}

#[gpui_kit::test]
fn matrix_inspector_follows_unified_selection_contract_and_port_key(cx: &mut TestAppContext) {
    use crate::ui::pages::{Page, WorkspaceView};

    let (view, cx, runtime) = test_shell(cx);
    open_graph_page(cx);
    let (node_id, port_id, route) = view.read_with(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        let edge = &graph.edges()[0];
        (
            edge.src(),
            edge.src_port(),
            (edge.src_port(), edge.dst_port()),
        )
    });

    // Holding a node across a switch to Matrix keeps the node inspector.
    view.update(cx, |shell, cx| {
        shell.selection.select_node(node_id);
        shell.presentation.workspace = WorkspaceView::Page(Page::Matrix);
        shell.chrome.inspector_open = true;
        cx.notify();
    });
    settle_spring(cx);
    assert!(
        cx.update(|window, _| window.try_find("graph-inspector").is_some()),
        "holding a node on Matrix must keep the node inspector"
    );

    // Changing selected_port must invalidate the cached inspector panel once.
    burn_in(&view, |cx| inspector_rebuilds(&view, cx), cx);
    let before = inspector_rebuilds(&view, cx);
    view.update(cx, |shell, cx| {
        shell.selection.select_port(node_id, port_id);
        cx.notify();
    });
    cached_frame(cx);
    assert_eq!(
        inspector_rebuilds(&view, cx),
        before + 1,
        "selected_port change must rebuild the inspector cache once"
    );

    // Switching to a route flips Matrix to the connection inspector.
    view.update(cx, |shell, cx| {
        shell.selection.select_route(Some(route));
        cx.notify();
    });
    cached_frame(cx);
    assert!(
        cx.update(|window, _| window.try_find("matrix-inspector").is_some()),
        "holding a route must show the connection inspector"
    );

    finish_service(runtime);
}

#[gpui_kit::test]
fn sidebar_edge_handles_and_matrix_dials_preserve_node_inspector(cx: &mut TestAppContext) {
    use crate::ui::inspector::dials::Dial;
    use crate::ui::pages::{Page, WorkspaceView};
    use crate::ui::shell::test_harness::wait_for;
    use moiren_core::graph::NodeKind;
    let (view, cx, runtime) = test_shell(cx);
    open_graph_page(cx);
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::EditGraph(GraphEdit::AddNode {
                kind: NodeKind::Gain,
                channels: 2,
            }));
        });
    });
    let gain = wait_for(Duration::from_secs(3), || {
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
                .find(|n| n.kind() == NodeKind::Gain)
                .map(|n| n.id())
        })
    });
    view.update(cx, |shell, cx| {
        shell.selection.select_node(gain);
        shell.chrome.inspector_open = true;
        cx.notify();
    });
    settle_panels(cx);

    // Toggling either sidebar edge handle must not clear the selected node.
    // Each toggle starts a width spring that moves the other handle, so let
    // it land before the next press: a click aimed at a moving handle lands
    // on the canvas behind it and clears the selection for real.
    for handle in ["library-toggle", "inspector-toggle", "inspector-toggle"] {
        cx.update(|window, cx| window.click(handle, cx));
        cached_frame(cx);
        let selected = view.read_with(cx, |shell, _| shell.selection.node);
        assert_eq!(
            selected,
            Some(gain),
            "clicking {handle} must preserve the selected node"
        );
        settle_spring(cx);
    }

    // Switching to Matrix while holding the Gain node must sync the exact
    // same inspector dials (Gain + Balance) as Graph.
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Matrix);
        shell.chrome.inspector_open = true;
        cx.notify();
    });
    settle_panels(cx);
    let has_dials = view.read_with(cx, |shell, cx| {
        let slots = &shell.inspector.read(cx).dials.slots;
        slots.contains_key(&Dial::Gain(gain)) && slots.contains_key(&Dial::Balance(gain))
    });
    assert!(
        has_dials,
        "Matrix node inspector must sync Gain and Balance dials just like Graph"
    );
    finish_service(runtime);
}

/// A Matrix frame that shows the node inspector (a node held, no route) is
/// a live surface: the root render must keep the inspector's meter demand
/// instead of pumping the meters as hidden. Before the fix every root
/// render released the demand and dropped the sampled observation while the
/// inspector's meter layer re-registered it on the next pump, so the
/// observation flipped in and out of the inspector key and the cached panel
/// rebuilt on every notified frame.
#[gpui_kit::test]
fn matrix_node_inspector_keeps_meter_demand_and_cache_across_frames(cx: &mut TestAppContext) {
    use crate::service::{
        AppRequest, InputSelection, ManagedDriver, ServiceRuntime, SessionPhase, SessionSpec,
        test_backend::FakeBackend,
    };
    use crate::ui::monitoring::MeterStatus;
    use crate::ui::pages::{Page, WorkspaceView};
    use crate::ui::shell::test_harness::{shell_with_state, wait_for};
    use crate::ui::state::UiState;
    use gpui_kit::AppContext;
    use std::sync::atomic::Ordering;

    // A real running session publishes level windows, so the inspector
    // demands the node's topic and samples its readout.
    let backend = FakeBackend::default();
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
    let topic = snapshot.signal_topics.node_levels[&node].clone();
    let state = cx.new(|_| UiState::new(handle, snapshot));
    let (view, cx) = shell_with_state(cx, state);
    cx.update(|window, _| window.resize(size(gpui_kit::px(1440.), gpui_kit::px(900.))));
    view.update(cx, |shell, cx| {
        shell.selection.select_node(node);
        shell.chrome.inspector_open = true;
        shell.presentation.workspace = WorkspaceView::Page(Page::Matrix);
        cx.notify();
    });
    settle_spring(cx);
    // Let the ballistics converge on the constant source so the observation
    // texts stop re-keying the panel on the sampling cadence.
    wait_until(Duration::from_secs(8), || {
        std::thread::sleep(Duration::from_millis(250));
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            let before = shell.inspector.read(cx).observation.clone();
            shell.pump_meters(cx);
            let after = shell.inspector.read(cx).observation.clone();
            before.is_some() && before == after
        })
    });
    burn_in(&view, |cx| inspector_rebuilds(&view, cx), cx);
    let before = inspector_rebuilds(&view, cx);
    for _ in 0..4 {
        // The meter layer's notify and the poll tick both re-render the root.
        view.update(cx, |_, cx| cx.notify());
        cached_frame(cx);
    }
    assert_eq!(
        inspector_rebuilds(&view, cx),
        before,
        "a Matrix frame with the node inspector live must not re-key the cached panel"
    );
    view.read_with(cx, |shell, cx| {
        assert_eq!(
            shell
                .inspector
                .read(cx)
                .observation
                .as_ref()
                .map(|snapshot| snapshot.status.clone()),
            Some(MeterStatus::Live),
            "the observation readout must stay sampled"
        );
    });
    assert_ne!(
        topic.business_subscribers(),
        0,
        "the selected node's level topic must stay demanded"
    );
    finish_service(runtime);
}

/// The widened EQ and spectrum plots share one temporary state behind the
/// inspector; on Matrix the shell's auto-collapse guard used to fold them on
/// the next frame (it knew only Graph and Mixer, and only the EQ). Holding
/// the node on Matrix must keep either plot widened across frames, and a
/// route selection — which swaps in the connection inspector — must fold it.
#[gpui_kit::test]
fn matrix_node_inspector_keeps_eq_and_spectrum_plots_widened_across_frames(
    cx: &mut TestAppContext,
) {
    use crate::ui::pages::{Page, WorkspaceView};
    use crate::ui::shell::test_harness::add_node_of_kind;
    use moiren_core::graph::NodeKind;
    let (view, cx, runtime) = test_shell(cx);
    open_graph_page(cx);
    let eq = add_node_of_kind(&view, cx, NodeKind::Eq, 2);
    let analyzer = add_node_of_kind(&view, cx, NodeKind::SpectrumAnalyzer, 2);
    let route = view.read_with(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        let edge = &graph.edges()[0];
        (edge.src_port(), edge.dst_port())
    });
    let widened = |cx: &mut VisualTestContext| {
        view.read_with(cx, |shell, cx| shell.inspector.read(cx).dials.eq_expanded)
    };
    for (node, toggle) in [(eq, "eq-expand"), (analyzer, "spectrum-expand")] {
        view.update(cx, |shell, cx| {
            shell.selection.select_node(node);
            shell.chrome.inspector_open = true;
            shell.presentation.workspace = WorkspaceView::Page(Page::Matrix);
            cx.notify();
        });
        settle_spring(cx);
        cx.update(|window, cx| window.click(toggle, cx));
        // The inspector width springs open: let it land, then keep drawing.
        settle_spring(cx);
        for _ in 0..3 {
            cx.update(|window, cx| window.render_frame(cx));
            assert_eq!(
                widened(cx),
                Some(node),
                "{toggle} must stay widened across Matrix frames"
            );
        }
        // The Matrix page sets a route beside the held node; the connection
        // inspector that follows has no wide plot, so the state must go.
        view.update(cx, |shell, cx| {
            shell.selection.route = Some(route);
            cx.notify();
        });
        cx.update(|window, cx| window.render_frame(cx));
        assert_eq!(widened(cx), None, "a route selection must fold {toggle}");
    }
    finish_service(runtime);
}
