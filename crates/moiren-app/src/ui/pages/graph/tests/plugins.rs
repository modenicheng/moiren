use super::*;
use crate::service::{
    AppRequest, GraphEdit, ManagedDriver, PluginAssignment, PluginAvailability, PluginScanConfig,
    PluginScanPhase, PluginScanSummary, ServiceContext, ServiceRuntime,
};
use moiren_core::graph::{NodeId, NodeKind};
use moiren_plugins::{
    sandbox::{PluginClassIdentity, PluginClassOutcome, PluginProbeResult},
    spec::{PluginFormat, PluginSupportError},
};
use std::path::{Path, PathBuf};

fn open_inspector(view: &Entity<StudioShell>, cx: &mut VisualTestContext, node: NodeId) {
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    view.update(cx, |shell, cx| {
        shell.selection.node = Some(node);
        shell.open_inspector();
        cx.notify();
    });
    settle_panels(cx);
}

#[gpui_kit::test]
fn plugin_inspector_distinguishes_empty_scanning_and_unmatched_results(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime) = test_shell(cx);
    let node = add_node(&view, cx, NodeKind::Plugin);
    open_inspector(&view, cx, node);
    cx.update(|window, _| {
        assert!(window.find("plugin-picker-empty").visible());
        for action in [
            "plugin-scan-now",
            "plugin-import-file",
            "plugin-import-package",
            "plugin-manage-locations",
        ] {
            assert!(window.find(action).visible());
        }
    });

    // The result cache must observe a scan-only publication while the same
    // plugin node and library ride along unchanged.
    let initial = view.update(cx, |shell, cx| shell.state.read(cx).snapshot.clone());
    let mut scanning = (*initial).clone();
    scanning.plugin_scan.phase = PluginScanPhase::Scanning;
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, cx| {
            state.snapshot = Arc::new(scanning);
            cx.notify();
        });
    });
    render(cx);
    cx.update(|window, cx| {
        assert!(window.find("plugin-picker-scanning").visible());
        assert!(window.try_find("plugin-picker-empty").is_none());
        assert!(window.find("plugin-scan-now").visible());
        assert!(window.find("plugin-import-file").visible());
        assert!(window.find("plugin-manage-locations").visible());
        window.click("plugin-scan-now", cx);
    });
    let handle = runtime.handle();
    let receipt = handle
        .try_request_tracked(AppRequest::SetGainPan { gain: 1., pan: 0. })
        .unwrap();
    let unchanged = wait_for(Duration::from_secs(3), || {
        let snapshot = handle.try_snapshot()?;
        (snapshot.consumed_request_id >= receipt).then_some(snapshot)
    });
    assert!(unchanged.plugin_scan.result.is_none());

    let (library, key) = preset_library_fixture();
    let mut completed = (*initial).clone();
    completed.plugins = Arc::new(library);
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, cx| {
            state.snapshot = Arc::new(completed);
            cx.notify();
        });
    });
    render(cx);
    let row = format!("bind-plugin-{key}");
    cx.update(|window, cx| {
        assert!(window.find(row.clone()).visible());
        assert!(window.try_find("plugin-picker-scanning").is_none());
        window.click("plugin-format-vst3", cx);
    });
    render(cx);
    cx.update(|window, cx| {
        assert!(window.find("plugin-picker-no-matches").visible());
        assert!(window.try_find(row.clone()).is_none());
        window.click("plugin-format-clap", cx);
    });
    render(cx);
    cx.update(|window, _| assert!(window.find(row).visible()));
    finish_service(runtime);
}

#[gpui_kit::test]
fn plugin_search_keeps_delete_and_undo_in_the_input(cx: &mut gpui_kit::TestAppContext) {
    let (library, key) = preset_library_fixture();
    let mut context = ServiceContext::default();
    context.plugins = Arc::new(library);
    let (view, cx, runtime) = test_shell_with(cx, context);
    let node = add_node(&view, cx, NodeKind::Plugin);
    open_inspector(&view, cx, node);
    let handle = runtime.handle();
    let before = view.update(cx, |shell, cx| {
        shell.state.read(cx).snapshot.graph.candidate_revision
    });
    cx.update(|window, cx| {
        crate::ui::shell::bind_graph_history_shortcuts(cx);
        window.click("plugin-search", cx);
    });
    cx.simulate_input("unmatched");
    render(cx);
    cx.update(|window, _| assert!(window.find("plugin-picker-no-matches").visible()));
    cx.simulate_keystrokes("ctrl-a delete");
    render(cx);
    let query = |cx: &mut VisualTestContext| {
        view.update(cx, |shell, cx| {
            shell.inspector.plugin_search.read(cx).value()
        })
    };
    assert_eq!(query(cx).as_str(), "");
    cx.update(|window, _| assert!(window.find(format!("bind-plugin-{key}")).visible()));
    cx.simulate_keystrokes("ctrl-z");
    render(cx);
    assert_eq!(query(cx).as_str(), "unmatched");
    cx.update(|window, _| assert!(window.find("plugin-picker-no-matches").visible()));

    // Seal the service request stream so any leaked Delete or Undo has been
    // consumed before checking the journal and node.
    let barrier = handle
        .try_request_tracked(AppRequest::SetGainPan { gain: 1., pan: 0. })
        .unwrap();
    wait_until(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell.state.read(cx).snapshot.consumed_request_id >= barrier
        })
    });
    view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph;
        assert_eq!(graph.candidate_revision, before);
        assert!(graph.node(node).is_some());
        assert_eq!(shell.selection.node, Some(node));
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn plugin_chip_opens_inspector_and_locations_return_to_the_same_node(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime) = test_shell(cx);
    let node = add_node(&view, cx, NodeKind::Plugin);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    view.update(cx, |shell, cx| {
        shell.chrome.inspector_open = false;
        shell.chrome.sidebar_open = false;
        cx.notify();
    });
    settle_panels(cx);
    let frame = canvas_frame(&view, cx);
    let index = frame
        .world
        .nodes
        .iter()
        .position(|card| card.node_id == Some(node))
        .unwrap();
    assert!(frame.world.nodes[index].opens_details);
    let chip = frame.nodes[index].chip.as_ref().unwrap().bounds;
    cx.simulate_click(
        frame.bounds.origin
            + point(
                px(chip.origin.x + chip.size.width / 2.),
                px(chip.origin.y + chip.size.height / 2.),
            ),
        Modifiers::default(),
    );
    settle_panels(cx);
    cx.update(|window, cx| {
        assert!(window.find("plugin-search").visible());
        assert!(window.try_find("binding-menu").is_none());
        window.click("plugin-manage-locations", cx);
    });
    cx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.find("settings-page").visible());
        assert!(window.find("settings-plugins-scan").visible());
        window.click("close-settings", cx);
    });
    render(cx);
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.presentation.workspace,
            pages::WorkspaceView::Page(pages::Page::Graph)
        );
        assert_eq!(shell.selection.node, Some(node));
        assert!(shell.chrome.inspector_open);
    });
    cx.update(|window, _| assert!(window.find("plugin-search").visible()));
    finish_service(runtime);
}

#[gpui_kit::test]
fn large_plugin_catalog_renders_only_visible_rows_and_can_scroll_to_last(
    cx: &mut gpui_kit::TestAppContext,
) {
    use moiren_plugins::{
        sandbox::{SandboxDescriptor, SandboxReport},
        spec::PluginDescriptor,
    };
    const ROWS: usize = 200;
    let descriptors: Vec<_> = (0..ROWS)
        .map(|index| SandboxDescriptor {
            descriptor: PluginDescriptor {
                format: PluginFormat::Clap,
                path: "fixtures/picker.clap".into(),
                id: format!("org.moiren.fixture-{index:03}"),
                name: format!("Effect {index:03}"),
                vendor: "Moiren".into(),
                version: "1".into(),
                input_channels: 2,
                output_channels: 2,
                is_synth: false,
                has_editor: false,
            },
            parameters: Vec::new(),
            latency_frames: 0,
            presets: Vec::new(),
        })
        .collect();
    let first = format!("bind-plugin-{}", descriptors[0].descriptor.stable_id());
    let last = format!(
        "bind-plugin-{}",
        descriptors.last().unwrap().descriptor.stable_id()
    );
    let mut context = ServiceContext::default();
    context.plugins = Arc::new(crate::service::PluginLibrary::from_sandbox_report(
        SandboxReport {
            descriptors,
            failures: Vec::new(),
        },
    ));
    let (view, cx, runtime) = test_shell_with(cx, context);
    let node = add_node(&view, cx, NodeKind::Plugin);
    open_inspector(&view, cx, node);
    cx.update(|window, _| {
        assert!(window.find(first).visible());
        assert!(window.try_find(last.clone()).is_none());
    });
    view.update(cx, |shell, cx| {
        shell.inspector.plugin_scroll.scroll_to_bottom();
        // Force the cached tree to run the list's new prepaint once even
        // though scroll_to_bottom schedules the offset change for layout.
        shell
            .inspector
            .plugin_scroll
            .0
            .borrow()
            .base_handle
            .set_offset(point(px(0.), px(-1.)));
        cx.notify();
    });
    render(cx);
    cx.update(|window, _| assert!(window.find(last).visible()));
    finish_service(runtime);
}

struct ScanFixture(PathBuf);

impl ScanFixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "moiren-graph-plugin-picker-{}",
            gpui_kit::accesskit::Uuid::new_v4()
        ));
        std::fs::create_dir(&root).unwrap();
        Self(root.canonicalize().unwrap())
    }

    fn plugin(&self, name: &str) -> PathBuf {
        self.0.join(format!("{name}.clap"))
    }

    fn cached_module(path: &Path, report: serde_json::Value) -> (PathBuf, serde_json::Value) {
        std::fs::write(path, b"fixture cache hit").unwrap();
        let metadata = std::fs::metadata(path).unwrap();
        // v2's cache key is the canonical Windows path, case folded and
        // without the verbatim disk prefix. The fingerprint must match the
        // marker file so the managed worker can use the report without probing.
        let canonical = path.canonicalize().unwrap();
        let key = canonical.to_string_lossy().to_lowercase();
        #[cfg(windows)]
        let key = key.strip_prefix(r"\\?\").unwrap_or(&key).to_owned();
        (
            PathBuf::from(key),
            serde_json::json!({
                "path": path,
                "format": PluginFormat::Clap,
                "fingerprint": { "modified": metadata.modified().unwrap(), "size": metadata.len() },
                "report": report,
            }),
        )
    }

    fn context(&self) -> ServiceContext {
        let unsupported = self.plugin("instrument");
        let report = PluginProbeResult {
            module: unsupported.clone(),
            classes: vec![PluginClassOutcome::Unsupported {
                identity: PluginClassIdentity {
                    module: unsupported.clone(),
                    format: PluginFormat::Clap,
                    class_id: Some("effect".into()),
                    name: "Fixture Instrument".into(),
                    vendor: "Moiren".into(),
                    version: "1".into(),
                    is_synth: true,
                    has_editor: false,
                },
                reason: PluginSupportError::NoAudioPorts {
                    input: 0,
                    output: 2,
                },
            }],
        };
        let modules = std::collections::BTreeMap::from([
            Self::cached_module(&unsupported, serde_json::json!({ "Probed": report })),
            Self::cached_module(
                &self.plugin("quarantine"),
                serde_json::json!({ "ProcessFailed": "Timeout" }),
            ),
        ]);
        let preferences = self.0.join("preferences.json");
        crate::project::write_json(
            &self.0.join("plugin-scan-cache.json"),
            &serde_json::json!({ "version": 2, "modules": modules }),
        )
        .unwrap();
        let mut context = ServiceContext::default();
        context.restore_plugin_scan(
            PluginScanConfig {
                files: vec![unsupported, self.plugin("quarantine")],
                folders: vec![self.0.clone()],
                use_default_folders: false,
            },
            Some(&preferences),
        );
        assert_eq!(context.plugins.unsupported().len(), 1);
        assert_eq!(context.plugins.quarantined().len(), 1);
        context
    }
}

impl Drop for ScanFixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[gpui_kit::test]
fn unavailable_plugin_inspector_keeps_clear_and_the_saved_preset(
    cx: &mut gpui_kit::TestAppContext,
) {
    let fixture = ScanFixture::new();
    let mut context = fixture.context();
    context
        .graph
        .edit(GraphEdit::AddNode {
            kind: NodeKind::Plugin,
            channels: 2,
        })
        .unwrap();
    let node = context
        .graph
        .snapshot_ref()
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Plugin)
        .unwrap()
        .id();
    let missing = format!("CLAP|effect|{}", fixture.plugin("missing").display());
    let assignment = |id, preset_program| PluginAssignment {
        id,
        preset: None,
        preset_program: Some(preset_program),
    };
    context
        .graph
        .edit(GraphEdit::BindPlugin {
            node,
            assignment: Some(assignment(missing.clone(), 6)),
            adapt_channels: None,
        })
        .unwrap();
    let runtime = ServiceRuntime::spawn_with_context(
        ManagedDriver::new(|_| panic!("plugin inspector tests must not open audio")),
        context,
    )
    .unwrap();
    let handle = runtime.handle();
    handle
        .try_request(AppRequest::ScanPlugins { force: false })
        .unwrap();
    let snapshot = wait_for(Duration::from_secs(3), || {
        let snapshot = handle.try_snapshot()?;
        matches!(
            &snapshot.plugin_scan.result,
            Some(PluginScanSummary::Completed { .. })
        )
        .then_some(snapshot)
    });
    assert!(matches!(
        snapshot.plugins.resolve_assignment(&missing),
        PluginAvailability::Missing
    ));
    let state = cx.new(|_| UiState::new(handle.clone(), snapshot));
    let (view, cx) = shell_with_state(cx, state);
    open_inspector(&view, cx, node);
    let assert_availability = |cx: &mut VisualTestContext, status| {
        cx.update(|window, _| {
            assert!(window.find(status).visible());
            assert!(window.find("unbind").visible());
            assert_eq!(
                window.find("plugin-preset-selection").label().unwrap(),
                rust_i18n::t!("Program %{index}", index = 7).as_ref(),
            );
            assert!(window.try_find("preset-default").is_none());
            assert!(window.try_find("preset-6").is_none());
        })
    };
    assert_availability(cx, "plugin-assignment-missing");
    let unsupported = format!("CLAP|effect|{}", fixture.plugin("instrument").display());
    cx.update(|window, cx| {
        assert!(window.find("plugin-picker-incompatible").visible());
        let unsupported = window.find("unsupported-plugin-0");
        assert!(unsupported.visible());
        assert!(unsupported.label().unwrap().contains("Fixture Instrument"));
        window.click("unsupported-plugin-0", cx);
    });
    let receipt = handle
        .try_request_tracked(AppRequest::SetGainPan { gain: 1., pan: 0. })
        .unwrap();
    let unchanged = wait_for(Duration::from_secs(3), || {
        let snapshot = handle.try_snapshot()?;
        (snapshot.consumed_request_id >= receipt).then_some(snapshot)
    });
    assert_eq!(
        unchanged
            .graph
            .node(node)
            .unwrap()
            .plugin
            .as_ref()
            .unwrap()
            .id,
        missing
    );

    let out_of_scope = fixture.0.with_extension("clap");
    for (id, status) in [
        (
            format!("CLAP|effect|{}", out_of_scope.display()),
            "plugin-assignment-out-of-scope",
        ),
        (
            format!("CLAP|effect|{}", fixture.plugin("quarantine").display()),
            "plugin-assignment-quarantined",
        ),
        (unsupported, "plugin-assignment-unsupported"),
    ] {
        let saved = assignment(id, 6);
        handle
            .try_request(AppRequest::EditGraph(GraphEdit::BindPlugin {
                node,
                assignment: Some(saved.clone()),
                adapt_channels: None,
            }))
            .unwrap();
        wait_for_graph(&view, cx, |graph| {
            graph.node(node).unwrap().plugin.as_ref() == Some(&saved)
        });
        assert_availability(cx, status);
    }
    cx.update(|window, cx| window.click("unbind", cx));
    wait_for_graph(&view, cx, |graph| {
        graph.node(node).unwrap().plugin.is_none()
    });
    finish_service(runtime);
}
