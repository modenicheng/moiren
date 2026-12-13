use std::{path::PathBuf, time::Duration};

use gpui_kit::{AppContext, SharedString, px};
use moiren_plugins::{
    sandbox::{SandboxDescriptor, SandboxReport},
    spec::{PluginBusLayout, PluginDescriptor, PluginFormat},
};

use super::*;
use crate::{
    project,
    service::{
        AppRequest, CoreDriver, JobPool, ManagedDriver, PluginImportKind, PluginLibrary,
        PluginScanConfig, PluginScanId, PluginScanPhase, PluginScanProgress, PluginScanSnapshot,
        PluginScanSummary, ServiceContext, ServiceDriver, ServiceRuntime,
    },
    ui::{
        shell::test_harness::{initial_projection, shell_with_state, test_shell_with, wait_until},
        state::UiState,
    },
};

fn open_plugins(cx: &mut VisualTestContext) {
    cx.simulate_resize(size(px(1440.), px(1100.)));
    cx.update(|window, cx| {
        window.click("open-settings", cx);
        window.click("settings-nav-plugins", cx);
    });
}

fn seeded_plugin(name: &str, vendor: &str, format: PluginFormat, file: &str) -> SandboxDescriptor {
    SandboxDescriptor {
        descriptor: PluginDescriptor {
            format,
            path: PathBuf::from(file),
            id: name.into(),
            name: name.into(),
            vendor: vendor.into(),
            version: "1.2".into(),
            input_channels: 2,
            output_channels: 2,
            is_synth: false,
            has_editor: false,
            categories: Vec::new(),
            buses: PluginBusLayout::default(),
        },
        parameters: Vec::new(),
        latency_frames: 0,
        presets: Vec::new(),
    }
}

#[gpui_kit::test]
fn settings_plugins_filters_searchable_rows_and_keeps_feedback_local(cx: &mut TestAppContext) {
    let vst = seeded_plugin("Equalizer", "North Audio", PluginFormat::Vst3, "fx/Eq.vst3");
    let clap = seeded_plugin(
        "Compressor",
        "South Audio",
        PluginFormat::Clap,
        "fx/Comp.clap",
    );
    let vst_row = SharedString::from(format!(
        "settings-plugin-usable-{}",
        vst.descriptor.stable_id()
    ));
    let clap_row = SharedString::from(format!(
        "settings-plugin-usable-{}",
        clap.descriptor.stable_id()
    ));
    let mut context = ServiceContext::default();
    context.replace_plugins(PluginLibrary::from_sandbox_report(SandboxReport {
        descriptors: vec![vst, clap],
        failures: Vec::new(),
    }));
    let (view, cx, runtime) = test_shell_with(cx, context);
    open_plugins(cx);
    cx.update(|window, _| {
        assert!(window.find(vst_row.clone()).visible());
        assert!(window.find(clap_row.clone()).visible());
        assert!(window.find("settings-plugins-import-file").visible());
        assert!(window.find("settings-plugins-import-bundle").visible());
        assert!(window.find("settings-plugins-import-folder").visible());
    });
    cx.update(|window, cx| window.click("settings-plugins-filter-vst3", cx));
    cx.update(|window, _| {
        assert!(window.find(vst_row.clone()).visible());
        assert!(window.try_find(clap_row.clone()).is_none());
    });
    let search = view.read_with(cx, |shell, _| shell.settings.plugins.search.clone());
    cx.update(|window, cx| {
        search.update(cx, |input, cx| {
            input.set_value("  SOUTH AUDIO  ", window, cx)
        })
    });
    cached_frame(cx);
    cx.update(|window, _| {
        assert!(window.find("settings-plugins-library-empty").visible());
        assert!(window.try_find(vst_row.clone()).is_none());
    });
    cx.update(|window, cx| window.click("settings-plugins-filter-all", cx));
    cx.update(|window, _| {
        assert!(window.find(clap_row.clone()).visible());
        assert!(window.try_find(vst_row.clone()).is_none());
    });
    view.update(cx, |shell, cx| {
        shell.settings.plugins.dialog_error = Some("picker test detail".into());
        cx.notify();
    });
    cached_frame(cx);
    cx.update(|window, _| {
        assert!(
            window
                .find("settings-plugins-dialog-error")
                .label()
                .unwrap()
                .contains("picker test detail")
        );
    });
    cx.update(|window, cx| window.click("settings-nav-diagnostics", cx));
    cx.update(|window, _| assert!(window.try_find("settings-plugins-dialog-error").is_none()));
    finish_service(runtime);
}

#[gpui_kit::test]
fn settings_plugins_persists_the_defaults_switch_import_and_path_removal(cx: &mut TestAppContext) {
    let scratch = std::env::temp_dir().join(format!(
        "moiren-settings-plugins-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
    ));
    let folder = scratch.join("effects");
    let preferences_path = scratch.join("preferences.json");
    std::fs::create_dir_all(&folder).unwrap();
    project::save_preferences_at(&preferences_path, &project::AppPreferences::default()).unwrap();
    let driver = ManagedDriver::new(|_| panic!("the plugin Settings test must not open audio"));
    let mut context = ServiceContext::default();
    context.restore_plugin_scan(PluginScanConfig::default(), None);
    let (view, cx, runtime) = shell_with_driver(cx, driver, context);
    view.update(cx, |shell, _| {
        shell.preferences.path = Some(preferences_path.clone());
        shell.preferences.values = project::AppPreferences::default();
    });
    open_plugins(cx);
    cx.update(|window, cx| {
        assert_eq!(
            window
                .find("settings-plugins-use-default-folders")
                .checked(),
            Some(true)
        );
        window.click("settings-plugins-default-folders", cx);
        window.click("settings-plugins-use-default-folders", cx);
    });
    let persisted = |expected: &PluginScanConfig| {
        project::load_preferences_at(&preferences_path)
            .is_ok_and(|preferences| preferences.plugin_scan_config() == *expected)
    };
    let mut expected = PluginScanConfig {
        use_default_folders: false,
        ..Default::default()
    };
    wait_until(Duration::from_secs(3), || {
        refresh_snapshot(&view, cx);
        persisted(&expected)
    });
    cx.update(|window, _| {
        assert_eq!(
            window
                .find("settings-plugins-use-default-folders")
                .checked(),
            Some(false)
        )
    });

    // Simulate a picker returning one selected folder through the real shell
    // request and managed import worker, without opening a native dialog.
    view.update(cx, |shell, cx| {
        shell.request_plugin_action(
            AppRequest::ImportPluginPaths {
                kind: PluginImportKind::Directory,
                paths: vec![folder.clone()],
            },
            cx,
        );
    });
    expected.folders.push(folder);
    wait_until(Duration::from_secs(3), || {
        refresh_snapshot(&view, cx);
        persisted(&expected)
            && view.read_with(cx, |shell, cx| {
                matches!(
                    shell.state.read(cx).snapshot.plugin_scan.result,
                    Some(PluginScanSummary::Completed { .. })
                )
            })
    });
    cx.update(|window, cx| {
        assert!(window.find("settings-plugin-folder-0").visible());
        window.click("settings-plugin-folder-remove-0", cx);
    });
    expected.folders.clear();
    wait_until(Duration::from_secs(3), || {
        refresh_snapshot(&view, cx);
        persisted(&expected)
    });
    cx.update(|window, _| assert!(window.try_find("settings-plugin-folder-0").is_none()));
    // This parent is a file, so the following preference write must fail.
    view.update(cx, |shell, _| {
        shell.preferences.path = Some(preferences_path.join("preferences.json"));
    });
    cx.update(|window, cx| window.click("settings-plugins-use-default-folders", cx));
    wait_until(Duration::from_secs(3), || {
        refresh_snapshot(&view, cx);
        view.read_with(cx, |shell, _| {
            shell.preferences.plugin_save_error().is_some()
        })
    });
    cx.update(|window, _| assert!(window.find("settings-plugins-save-error").visible()));
    view.read_with(cx, |shell, cx| {
        assert!(shell.project_io.message.is_none());
        assert!(shell.state.read(cx).snapshot.graph.last_error.is_none());
    });
    finish_service(runtime);
    std::fs::remove_dir_all(scratch).unwrap();
}

#[gpui_kit::test]
fn settings_plugins_projects_scan_progress_and_dispatches_cancel(cx: &mut TestAppContext) {
    struct ControlledScan;
    impl ServiceDriver for ControlledScan {
        fn request(
            &mut self,
            context: &mut ServiceContext,
            pool: &mut JobPool,
            request: AppRequest,
        ) {
            match request {
                AppRequest::CancelPluginScan => {
                    if context.plugin_scan_mut().phase == PluginScanPhase::Cancelling {
                        context.plugin_scan_mut().result = Some(PluginScanSummary::Cancelled);
                    }
                    context.plugin_scan_mut().phase = PluginScanPhase::Cancelling;
                }
                request => CoreDriver.request(context, pool, request),
            }
        }
        fn is_drained(&self) -> bool {
            true
        }
    }
    let mut context = ServiceContext::default();
    *context.plugin_scan_mut() = PluginScanSnapshot {
        id: Some(PluginScanId(1)),
        phase: PluginScanPhase::Scanning,
        progress: Some(PluginScanProgress {
            total_files: 8,
            settled_files: 3,
            cache_hits: 2,
            current_module: None,
        }),
        result: None,
    };
    let (view, cx, runtime) = shell_with_driver(cx, ControlledScan, context);
    open_plugins(cx);
    cx.update(|window, cx| {
        assert!(window.find("settings-plugins-progress").visible());
        let counts = window.find("settings-plugins-progress-counts");
        assert!(counts.label().unwrap().contains("3 / 8"));
        assert!(counts.label().unwrap().contains('2'));
        window.click("settings-plugins-scan", cx);
        window.click("settings-plugins-cancel", cx);
    });
    wait_until(Duration::from_secs(3), || {
        refresh_snapshot(&view, cx);
        view.read_with(cx, |shell, cx| {
            shell.state.read(cx).snapshot.plugin_scan.phase == PluginScanPhase::Cancelling
        })
    });
    cx.update(|window, cx| {
        assert!(window.find("settings-plugins-phase").visible());
        assert!(window.find("settings-plugins-progress").visible());
        window.click("settings-plugins-cancel", cx);
    });
    let handle = runtime.handle();
    let barrier = handle
        .try_request_tracked(AppRequest::SetGainPan { gain: 1., pan: 0. })
        .unwrap();
    wait_until(Duration::from_secs(3), || {
        refresh_snapshot(&view, cx);
        view.read_with(cx, |shell, cx| {
            shell.state.read(cx).snapshot.consumed_request_id >= barrier
        })
    });
    view.read_with(cx, |shell, cx| {
        let state = shell.state.read(cx);
        assert!(state.snapshot.plugin_scan.result.is_none());
        assert!(!state.pending_request);
    });
    finish_service(runtime);
}

fn shell_with_driver(
    cx: &mut TestAppContext,
    driver: impl ServiceDriver,
    context: ServiceContext,
) -> (Entity<StudioShell>, &mut VisualTestContext, ServiceRuntime) {
    let runtime = ServiceRuntime::spawn_with_context(driver, context).unwrap();
    let handle = runtime.handle();
    let snapshot = initial_projection(&handle);
    let state = cx.new(|_| UiState::new(handle, snapshot));
    let (view, cx) = shell_with_state(cx, state);
    (view, cx, runtime)
}

fn refresh_snapshot(view: &Entity<StudioShell>, cx: &mut VisualTestContext) {
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| state.poll());
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    cx.run_until_parked();
}
