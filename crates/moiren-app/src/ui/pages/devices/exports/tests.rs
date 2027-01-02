use super::{IntentEdit, create_export, edit_export};
use crate::service::{ExportDirection, ExportIntent, ServiceGraph};
use moiren_engine::node::VirtualEndpointId;

fn id(value: u8) -> VirtualEndpointId {
    VirtualEndpointId::from_bytes([value; 16])
}

#[test]
fn create_supports_both_directions_and_shapes_without_binding_or_default_authority() {
    for direction in [ExportDirection::Playback, ExportDirection::Microphone] {
        for channels in [1, 2] {
            let graph = ServiceGraph::default().snapshot();
            let exports = create_export(&graph, id(1), direction, "My endpoint", channels).unwrap();
            assert_eq!(exports.len(), 1);
            assert_eq!(exports[0].direction, direction);
            assert_eq!(exports[0].channels, channels);
            assert_eq!(exports[0].name, "My endpoint");
            assert!(exports[0].enabled);
            assert_eq!(exports[0].binding, None);
            assert!(
                graph.exports.is_empty(),
                "only a service request edits intent"
            );
        }
    }
}

#[test]
fn create_rejects_bad_names_shapes_and_duplicate_identity() {
    let mut graph = ServiceGraph::default().snapshot();
    for name in ["", "  ", "bad\nname", &"x".repeat(64), &"😀".repeat(32)] {
        assert!(create_export(&graph, id(1), ExportDirection::Playback, name, 2).is_err());
    }
    assert!(create_export(&graph, id(1), ExportDirection::Playback, "Name", 3).is_err());
    graph.exports = create_export(&graph, id(1), ExportDirection::Playback, "First", 2).unwrap();
    assert!(create_export(&graph, id(1), ExportDirection::Microphone, "Second", 1).is_err());
}

#[test]
fn edits_preserve_other_intents_identity_and_channel_shape() {
    let mut graph = ServiceGraph::default().snapshot();
    graph.exports = create_export(&graph, id(1), ExportDirection::Playback, "First", 2).unwrap();
    graph.exports = create_export(&graph, id(2), ExportDirection::Microphone, "Second", 1).unwrap();
    let other = graph.exports[1].clone();
    graph.exports = edit_export(&graph, id(1), IntentEdit::Rename("Renamed".into())).unwrap();
    assert_eq!(graph.exports[0].name, "Renamed");
    graph.exports = edit_export(&graph, id(1), IntentEdit::Enabled(false)).unwrap();
    assert!(!graph.exports[0].enabled);
    assert_eq!(graph.exports[0].endpoint_id, id(1));
    assert_eq!(graph.exports[0].direction, ExportDirection::Playback);
    assert_eq!(graph.exports[0].channels, 2);
    assert_eq!(graph.exports[1], other);
    assert!(edit_export(&graph, id(1), IntentEdit::Rename("\t".into())).is_err());
    assert!(edit_export(&graph, id(3), IntentEdit::Remove).is_err());
    assert_eq!(
        edit_export(&graph, id(1), IntentEdit::Remove).unwrap(),
        vec![other]
    );
}

#[test]
fn create_enforces_service_export_limit() {
    let mut graph = ServiceGraph::default().snapshot();
    for value in 0..crate::service::MAX_EXPORTS as u8 {
        graph.exports =
            create_export(&graph, id(value), ExportDirection::Playback, "Export", 2).unwrap();
    }
    assert!(create_export(&graph, id(255), ExportDirection::Playback, "Overflow", 2).is_err());
}

/// Channel-shape edits still refuse an incompatible bound node, and the
/// binding itself is arranged through the service graph edits the node-side
/// surfaces send (design 23 §3.4: this page never binds).
#[test]
fn shape_edits_reject_incompatible_binding_then_allow_unbind_and_rebind() {
    for direction in [ExportDirection::Playback, ExportDirection::Microphone] {
        let mut service = ServiceGraph::default();
        let stereo = if direction == ExportDirection::Playback {
            service.snapshot().graph.nodes()[0].id()
        } else {
            service.snapshot().graph.nodes()[3].id()
        };
        service
            .edit(crate::service::GraphEdit::AddNode {
                kind: direction.node_kind(),
                channels: 1,
            })
            .unwrap();
        let mono = service.snapshot().graph.nodes()[4].id();
        service
            .edit(crate::service::GraphEdit::SetExports(vec![ExportIntent {
                endpoint_id: id(1),
                direction,
                name: "Endpoint".into(),
                channels: 2,
                enabled: true,
                binding: None,
            }]))
            .unwrap();
        service
            .edit(crate::service::GraphEdit::BindExport {
                endpoint_id: id(1),
                node: Some(stereo),
            })
            .unwrap();
        let before = service.snapshot();
        assert!(edit_export(&before, id(1), IntentEdit::Channels(1)).is_err());
        service
            .edit(crate::service::GraphEdit::BindExport {
                endpoint_id: id(1),
                node: None,
            })
            .unwrap();
        let mut candidate = service.snapshot();
        candidate.exports = edit_export(&candidate, id(1), IntentEdit::Channels(1)).unwrap();
        service
            .edit(crate::service::GraphEdit::SetExports(
                candidate.exports.clone(),
            ))
            .unwrap();
        let exports = candidate.exports;
        assert_eq!(exports[0].endpoint_id, id(1));
        assert_eq!(exports[0].name, "Endpoint");
        assert_eq!(exports[0].direction, direction);
        assert!(exports[0].enabled);
        // The service edit keeps direction and shape exclusive.
        assert!(
            service
                .edit(crate::service::GraphEdit::BindExport {
                    endpoint_id: id(1),
                    node: Some(stereo),
                })
                .is_err()
        );
        service
            .edit(crate::service::GraphEdit::BindExport {
                endpoint_id: id(1),
                node: Some(mono),
            })
            .unwrap();
        assert!(edit_export(&service.snapshot(), id(1), IntentEdit::Channels(2)).is_err());
        assert!(edit_export(&service.snapshot(), id(1), IntentEdit::Channels(0)).is_err());
        assert!(edit_export(&service.snapshot(), id(1), IntentEdit::Channels(3)).is_err());
    }
}

#[cfg(feature = "gpui-test")]
mod headless {
    use crate::service::{AppSnapshot, ExportDirection, GraphEdit, GraphSnapshot, ServiceRuntime};
    use crate::ui::pages::Page;
    use crate::ui::pages::{self, devices};
    use crate::ui::shell::test_harness::settle_panels;
    use crate::ui::shell::{StudioShell, UiState};
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        AppContext, Entity, ScrollDelta, SharedString, VisualTestContext, point, px, size,
    };

    #[track_caller]
    fn wait_for(
        view: &Entity<StudioShell>,
        cx: &mut VisualTestContext,
        ready: impl Fn(&AppSnapshot) -> bool,
    ) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            let done = view.update(cx, |shell, cx| {
                shell.state.update(cx, |state, _| state.poll());
                let state = shell.state.read(cx);
                !state.pending_request && ready(&state.snapshot)
            });
            if done {
                cx.update(|window, cx| window.render_frame(cx));
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "export request timed out"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    fn candidate(view: &Entity<StudioShell>, cx: &mut VisualTestContext) -> GraphSnapshot {
        view.update(cx, |shell, cx| {
            (*shell.state.read(cx).snapshot.graph).clone()
        })
    }

    fn scroll_to_control(cx: &mut VisualTestContext, id: impl Into<SharedString>) {
        scroll_in_container(cx, "virtual-export-list", id);
    }

    fn scroll_in_container(
        cx: &mut VisualTestContext,
        container_id: &'static str,
        id: impl Into<SharedString>,
    ) {
        let id = id.into();
        for _ in 0..80 {
            let ready = cx.update(|window, cx| {
                window.render_frame(cx);
                let container = window.find(container_id).bounds();
                let top = container.top() + px(8.);
                let bottom = container.bottom() - px(8.);
                let target = window.try_find(id.clone());
                if let Some(target) = &target {
                    let bounds = target.bounds();
                    if target.visible() && bounds.top() >= top && bounds.bottom() <= bottom {
                        assert!(bounds.size.width > px(0.) && bounds.size.height > px(0.));
                        assert!(
                            bounds.left() >= container.left(),
                            "{id}: {bounds:?} outside {container:?}"
                        );
                        assert!(
                            bounds.right() <= container.right(),
                            "{id}: {bounds:?} outside {container:?}"
                        );
                        return true;
                    }
                }
                let delta = if target.is_some_and(|target| target.bounds().top() < top) {
                    100.
                } else {
                    -100.
                };
                window.scroll(
                    container_id,
                    ScrollDelta::Pixels(point(px(0.), px(delta))),
                    cx,
                );
                false
            });
            if ready {
                return;
            }
        }
        panic!("control {id} cannot be fully reached by scrolling {container_id} at 1024x720");
    }

    #[gpui_kit::test]
    fn compact_virtual_device_controls_remain_reachable_by_scrolling_at_1024x720(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let runtime = ServiceRuntime::spawn().unwrap();
        let handle = runtime.handle();
        let snapshot = crate::ui::state::initial_snapshot(&handle).unwrap();
        let state = cx.new(|_| UiState::new(handle.clone(), snapshot));
        let (view, cx) = cx.add_window_view(|window, cx| StudioShell::new(state, window, cx, None));
        view.update(cx, |shell, cx| {
            shell.autosave.path = None;
            shell.preferences.path = None;
            shell.preferences.values.export_authorizations.clear();
            shell.presentation.workspace = pages::WorkspaceView::Page(pages::Page::Devices);
            shell.devices.device_tab = devices::DeviceTab::Exports;
            cx.notify();
        });
        cx.update(|window, cx| {
            window.resize(size(px(1024.), px(720.)));
            window.render_frame(cx);
        });
        for id in [
            "export-create-playback",
            "export-create-microphone",
            "export-create-mono",
            "export-create-stereo",
            "export-create-name",
            "export-create",
        ] {
            scroll_to_control(cx, id);
        }
        scroll_to_control(cx, "export-create");
        cx.update(|window, cx| window.click("export-create", cx));
        wait_for(&view, cx, |snapshot| snapshot.graph.exports.len() == 1);
        settle_panels(cx);
        for count in 2..=3 {
            scroll_to_control(cx, "export-create");
            cx.update(|window, cx| window.click("export-create", cx));
            wait_for(&view, cx, |snapshot| snapshot.graph.exports.len() == count);
            settle_panels(cx);
        }
        let exports = candidate(&view, cx).exports;
        // The service projects rows in endpoint-ID order, not creation order.
        let id = exports
            .iter()
            .map(|intent| intent.endpoint_id)
            .max()
            .unwrap();
        let row_id = SharedString::from(format!("export-row-{id}"));
        scroll_to_control(cx, row_id.clone());
        cx.update(|window, cx| window.click(row_id, cx));
        settle_panels(cx);
        let key = |action| SharedString::from(format!("export-{action}-{id}"));
        for action in ["mono", "stereo", "name", "rename", "toggle", "remove"] {
            scroll_in_container(cx, "export-inspector", key(action));
        }
        cx.update(|window, _| assert!(window.try_find(key("default")).is_none()));
        scroll_in_container(cx, "export-inspector", key("mono"));
        cx.update(|window, cx| window.click(key("mono"), cx));
        wait_for(&view, cx, |snapshot| {
            snapshot
                .graph
                .exports
                .iter()
                .any(|intent| intent.endpoint_id == id && intent.channels == 1)
        });
        scroll_in_container(cx, "export-inspector", key("toggle"));
        cx.update(|window, cx| window.click(key("toggle"), cx));
        wait_for(&view, cx, |snapshot| {
            snapshot
                .graph
                .exports
                .iter()
                .any(|intent| intent.endpoint_id == id && !intent.enabled)
        });
        scroll_to_control(cx, "export-create-name");
        cx.update(|window, cx| {
            window.click("export-create-name", cx);
            window.input("Compact", cx);
        });
        view.update(cx, |shell, cx| {
            assert!(
                shell
                    .devices
                    .export_controls
                    .name
                    .read(cx)
                    .value()
                    .contains("Compact")
            )
        });
        scroll_to_control(cx, "export-create");
        assert_eq!(candidate(&view, cx).exports.len(), 3);
        handle.request_exit();
        runtime.join().unwrap();
    }

    /// Creation, rename, toggle and removal stay; the binding column is
    /// gone (design 23 §3.4). The binding itself is what
    /// the node sends: the test drives the same graph edit the node-side
    /// dropdown dispatches, then the virtual device's user list carries the
    /// node read-only, with a working "Locate in graph" jump.
    #[gpui_kit::test]
    fn export_controls_create_toggle_and_remove_with_a_read_only_user_list(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let runtime = ServiceRuntime::spawn().unwrap();
        let handle = runtime.handle();
        let snapshot = crate::ui::state::initial_snapshot(&handle).unwrap();
        let state = cx.new(|_| UiState::new(handle.clone(), snapshot));
        let (view, cx) = cx.add_window_view(|window, cx| StudioShell::new(state, window, cx, None));
        view.update(cx, |shell, cx| {
            shell.autosave.path = None;
            shell.preferences.path = None;
            shell.preferences.values.export_authorizations.clear();
            shell.presentation.workspace = pages::WorkspaceView::Page(pages::Page::Devices);
            shell.devices.device_tab = devices::DeviceTab::Exports;
            shell.chrome.inspector_open = false;
            shell.chrome.sidebar_open = false;
            cx.notify();
        });
        cx.update(|window, cx| {
            window.resize(size(px(1440.), px(1600.)));
            window.render_frame(cx);
        });
        // Sidebar animation also moves the centered column horizontally.
        settle_panels(cx);
        cx.update(|window, cx| {
            for control in [
                "export-create-playback",
                "export-create-microphone",
                "export-create-mono",
                "export-create-stereo",
                "export-create-name",
                "export-create",
            ] {
                assert!(window.find(control).visible(), "missing control {control}");
            }
            window.click("export-create", cx);
        });
        wait_for(&view, cx, |snapshot| snapshot.graph.exports.len() == 1);
        settle_panels(cx);
        let first = candidate(&view, cx).exports[0].clone();
        assert_eq!(first.direction, ExportDirection::Playback);
        assert_eq!(first.channels, 2);
        assert!(first.enabled && first.binding.is_none());
        assert_eq!(candidate(&view, cx).active_revision, None);
        let id = first.endpoint_id;
        assert_eq!(
            view.read_with(cx, |shell, _| shell.devices.selected_export),
            Some(id)
        );
        let key = |action| SharedString::from(format!("export-{action}-{id}"));
        let graph = candidate(&view, cx);
        let source = graph
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == moiren_core::graph::NodeKind::Source)
            .unwrap()
            .id();
        // Unbound: the inspector points at the node instead of binding here.
        scroll_in_container(
            cx,
            "export-inspector",
            SharedString::from(format!("export-users-empty-{id}")),
        );
        cx.update(|window, _| {
            assert!(window.try_find(key("bind")).is_none());
            assert!(window.try_find(key("unbind")).is_none());
            assert!(
                window
                    .find(SharedString::from(format!("export-users-empty-{id}")))
                    .visible(),
                "the unbound hint must point at the graph nodes"
            );
        });
        // The node's own dropdown is the binding surface: replay the edit it
        // would send and watch the user list pick the node up.
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| {
                state.dispatch(crate::service::AppRequest::EditGraph(
                    GraphEdit::BindExport {
                        endpoint_id: id,
                        node: Some(source),
                    },
                ))
            });
            cx.notify();
        });
        wait_for(&view, cx, |snapshot| {
            snapshot.graph.exports[0].binding == Some(source)
        });
        assert_eq!(
            candidate(&view, cx).active_revision,
            None,
            "binding edits do not activate audio"
        );
        scroll_in_container(
            cx,
            "export-inspector",
            SharedString::from(format!("export-user-{id}-{source:?}")),
        );
        cx.update(|window, _| {
            assert!(
                window
                    .find(SharedString::from(format!("export-user-{id}-{source:?}")))
                    .visible(),
                "the bound node must list as the device's user"
            );
        });
        cx.update(|window, cx| {
            window.render_frame(cx);
            window.click(
                SharedString::from(format!("export-reveal-{id}-{source:?}")),
                cx,
            );
        });
        view.read_with(cx, |shell, _| {
            assert_eq!(shell.presentation.page(), Page::Graph);
            assert_eq!(shell.selection.node, Some(source));
            assert!(shell.chrome.inspector_open);
        });
        // Shape edits against a bound node still fail loudly, and removing
        // the binding is the node's clear action, exercised through the same
        // service edit before the shape can change.
        view.update(cx, |shell, cx| {
            shell.set_page(Page::Devices, cx);
            shell.devices.device_tab = devices::DeviceTab::Exports;
            shell.devices.selected_export = Some(id);
            cx.notify();
        });
        settle_panels(cx);
        scroll_in_container(cx, "export-inspector", key("mono"));
        cx.update(|window, cx| {
            window.render_frame(cx);
            window.click(key("mono"), cx);
            window.render_frame(cx);
            assert!(window.find("statusbar-faults").visible());
        });
        assert_eq!(candidate(&view, cx).exports[0].channels, 2);
        assert_eq!(candidate(&view, cx).exports[0].binding, Some(source));
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| {
                state.dispatch(crate::service::AppRequest::EditGraph(
                    GraphEdit::BindExport {
                        endpoint_id: id,
                        node: None,
                    },
                ))
            });
            cx.notify();
        });
        wait_for(&view, cx, |snapshot| {
            snapshot.graph.exports[0].binding.is_none()
        });
        cx.update(|window, cx| window.click(key("mono"), cx));
        wait_for(&view, cx, |snapshot| {
            snapshot.graph.exports[0].channels == 1
        });
        cx.update(|window, cx| window.click(key("stereo"), cx));
        wait_for(&view, cx, |snapshot| {
            snapshot.graph.exports[0].channels == 2
        });
        scroll_in_container(cx, "export-inspector", key("rename"));
        cx.update(|window, cx| {
            view.update(cx, |shell, cx| {
                shell.devices.export_controls.names[&id]
                    .input
                    .update(cx, |input, cx| {
                        input.set_value("Renamed Playback", window, cx)
                    });
            });
            window.render_frame(cx);
            window.click(key("rename"), cx);
        });
        wait_for(&view, cx, |snapshot| {
            snapshot.graph.exports[0].name == "Renamed Playback"
        });
        cx.update(|window, cx| window.click(key("toggle"), cx));
        wait_for(&view, cx, |snapshot| !snapshot.graph.exports[0].enabled);
        cx.update(|window, cx| window.click(key("toggle"), cx));
        wait_for(&view, cx, |snapshot| snapshot.graph.exports[0].enabled);
        cx.update(|window, _| assert!(window.try_find(key("default")).is_none()));
        cx.update(|window, cx| window.click(key("remove"), cx));
        wait_for(&view, cx, |snapshot| snapshot.graph.exports.is_empty());
        cx.update(|window, cx| window.render_frame(cx));
        assert_eq!(
            view.read_with(cx, |shell, _| shell.devices.selected_export),
            None,
            "removing the selected virtual device must clear selection"
        );
        cx.update(|window, cx| {
            window.click("export-create-microphone", cx);
            window.render_frame(cx);
            assert!(window.try_find("export-create-default-input").is_none());
            window.click("export-create-mono", cx);
            window.render_frame(cx);
            view.update(cx, |shell, cx| {
                shell
                    .devices
                    .export_controls
                    .name
                    .update(cx, |input, cx| input.set_value("My Microphone", window, cx));
            });
            window.render_frame(cx);
            window.click("export-create", cx);
        });
        wait_for(&view, cx, |snapshot| snapshot.graph.exports.len() == 1);
        let microphone = candidate(&view, cx).exports[0].clone();
        assert_ne!(
            microphone.endpoint_id, id,
            "removed identities must not be reused"
        );
        assert_eq!(microphone.direction, ExportDirection::Microphone);
        assert_eq!(microphone.channels, 1);
        assert_eq!(microphone.name, "My Microphone");
        assert!(microphone.enabled && microphone.binding.is_none());
        assert_eq!(candidate(&view, cx).active_revision, None);
        cx.update(|window, _| {
            let key = SharedString::from(format!("export-default-{}", microphone.endpoint_id));
            assert!(window.try_find(key).is_none());
        });
        view.read_with(cx, |shell, _| {
            assert!(shell.preferences.values.export_authorizations.is_empty());
        });
        handle.request_exit();
        runtime.join().unwrap();
    }

    #[gpui_kit::test]
    fn invalid_create_and_rename_show_existing_feedback_without_losing_drafts(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let runtime = ServiceRuntime::spawn().unwrap();
        let handle = runtime.handle();
        let snapshot = crate::ui::state::initial_snapshot(&handle).unwrap();
        let state = cx.new(|_| UiState::new(handle.clone(), snapshot));
        let (view, cx) = cx.add_window_view(|window, cx| StudioShell::new(state, window, cx, None));
        view.update(cx, |shell, cx| {
            shell.autosave.path = None;
            shell.preferences.path = None;
            shell.presentation.workspace = pages::WorkspaceView::Page(pages::Page::Devices);
            shell.devices.device_tab = devices::DeviceTab::Exports;
            shell.chrome.inspector_open = false;
            shell.chrome.sidebar_open = false;
            cx.notify();
        });
        cx.update(|window, cx| {
            window.resize(size(px(1440.), px(1600.)));
            window.render_frame(cx);
        });
        settle_panels(cx);
        cx.update(|window, cx| {
            view.update(cx, |shell, cx| {
                shell
                    .devices
                    .export_controls
                    .name
                    .update(cx, |input, cx| input.set_value("  ", window, cx))
            });
            window.render_frame(cx);
            window.click("export-create", cx);
            window.render_frame(cx);
            assert!(window.find("statusbar-faults").visible());
        });
        assert!(candidate(&view, cx).exports.is_empty());
        cx.update(|window, cx| {
            view.update(cx, |shell, cx| {
                // The typed failure carries the free-form validate_exports
                // prose as data; the old frozen string asserted "UTF-16".
                assert!(matches!(
                    &shell.state.read(cx).dispatch_error,
                    Some(crate::ui::state::UiFailure::ExportInvalid { reason })
                        if reason.contains("UTF-16")
                ));
                shell
                    .devices
                    .export_controls
                    .name
                    .update(cx, |input, cx| input.set_value("Valid", window, cx));
            });
            window.render_frame(cx);
            window.click("export-create", cx);
        });
        wait_for(&view, cx, |snapshot| snapshot.graph.exports.len() == 1);
        settle_panels(cx);
        let id = candidate(&view, cx).exports[0].endpoint_id;
        scroll_in_container(
            cx,
            "export-inspector",
            SharedString::from(format!("export-rename-{id}")),
        );
        cx.update(|window, cx| {
            view.update(cx, |shell, cx| {
                shell.devices.export_controls.names[&id]
                    .input
                    .update(cx, |input, cx| input.set_value("\t", window, cx))
            });
            window.render_frame(cx);
            window.click(SharedString::from(format!("export-rename-{id}")), cx);
            window.render_frame(cx);
            assert!(window.find("statusbar-faults").visible());
        });
        view.update(cx, |shell, cx| {
            assert_eq!(
                shell.devices.export_controls.names[&id]
                    .input
                    .read(cx)
                    .value()
                    .as_ref(),
                "\t"
            );
        });
        assert_eq!(candidate(&view, cx).exports[0].name, "Valid");
        handle.request_exit();
        runtime.join().unwrap();
    }
}
