// Shell tests: the settings page, its drafts, and device overrides.
use super::*;

fn settings_test_path(name: &str) -> std::path::PathBuf {
    std::env::temp_dir()
        .join(format!(
            "moiren-settings-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
        .join("preferences.json")
}

fn settle_settings(view: &gpui_kit::Entity<StudioShell>, cx: &mut gpui_kit::VisualTestContext) {
    wait_until(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
        });
        cx.update(|window, cx| window.render_frame(cx));
        cx.run_until_parked();
        view.update(cx, |shell, _| !shell.settings.editor.busy())
    });
    cx.run_until_parked();
}

/// The audio actions live at the very bottom of the scrolled settings
/// column, so a click needs the page scrolled to its end first — the
/// headless hit test does not clip to the window, which would otherwise let
/// a click on an off-screen button pass silently.
fn scroll_settings_to_bottom(cx: &mut gpui_kit::VisualTestContext) {
    cx.update(|window, cx| {
        window.scroll(
            "settings-scroll",
            gpui_kit::ScrollDelta::Pixels(point(px(0.), px(-4000.))),
            cx,
        );
        window.render_frame(cx);
    });
}

#[gpui_kit::test]
fn settings_page_replaces_workspace_and_restores_it_on_close(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, cx| {
        window.resize(gpui_kit::size(px(1440.), px(900.)));
        window.render_frame(cx);
        window.render_frame(cx);
    });
    view.update(cx, |shell, cx| {
        shell.graph_view.camera.pan_x = 123.;
        shell.graph_view.camera.pan_y = 87.;
        shell.graph_view.camera.zoom = 0.89;
        shell.graph_view.camera.adjusted = true;
        shell.selection.node = Some(shell.state.read(cx).snapshot.graph.graph.nodes()[1].id());
    });
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click("open-settings", cx);
        window.render_frame(cx);
        assert!(window.find("settings-page").visible());
        assert!(
            window.try_find("graph-page").is_none(),
            "settings replaces the workspace while open"
        );
        assert!(
            window.find("settings-save").visible(),
            "the audio footer stays visible"
        );
        window.press("delete", cx);
        for _ in 0..80 {
            window.press("tab", cx);
        }
        window.scroll(
            "settings-scroll",
            gpui_kit::ScrollDelta::Pixels(point(px(0.), px(-160.))),
            cx,
        );
    });
    cx.update(|window, cx| {
        view.update(cx, |shell, cx| {
            assert!(
                shell.settings.editor.focus.contains_focused(window, cx),
                "Tab remains inside the page"
            );
            assert_eq!(shell.state.read(cx).snapshot.graph.graph.nodes().len(), 4);
            assert!(shell.selection.node.is_some());
            assert_eq!(
                (
                    shell.graph_view.camera.pan_x,
                    shell.graph_view.camera.pan_y,
                    shell.graph_view.camera.zoom
                ),
                (123., 87., 0.89)
            );
        });
        window.press("escape", cx);
        assert!(window.try_find("settings-page").is_none());
        assert!(window.find("graph-page").visible());
        view.update(cx, |shell, cx| {
            assert_eq!(shell.presentation.page(), pages::Page::Graph);
            assert!(!shell.presentation.workspace.is_settings());
            assert!(!shell.settings.editor.focus.contains_focused(window, cx));
            assert_eq!(
                (
                    shell.graph_view.camera.pan_x,
                    shell.graph_view.camera.pan_y,
                    shell.graph_view.camera.zoom
                ),
                (123., 87., 0.89),
                "workspace state survives the settings round trip"
            );
        });
        // The gear toggles the page.
        window.click("open-settings", cx);
        assert!(window.find("settings-page").visible());
        window.click("open-settings", cx);
        assert!(window.try_find("settings-page").is_none());
        // A workspace tab switches away and closes the page.
        window.click("open-settings", cx);
        window.click("tab-mixer", cx);
        assert!(window.try_find("settings-page").is_none());
        assert!(window.find("mixer-page").visible());
        assert_eq!(window.find("tab-graph").selected(), Some(false));
        window.click("tab-graph", cx);
        assert!(window.find("graph-page").visible());
        window.click("open-settings", cx);
        window.click("close-settings", cx);
        assert!(window.try_find("settings-page").is_none());
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn settings_controls_are_drafts_until_save_and_stopped_save_never_starts_audio(
    cx: &mut gpui_kit::TestAppContext,
) {
    use moiren_engine::audio_config::{AudioBackend, ProcessingPrecision};
    let (view, cx, runtime) = test_shell(cx);
    let path = settings_test_path("draft");
    view.update(cx, |shell, cx| {
        shell.preferences.values = crate::project::AppPreferences::default();
        shell.preferences.path = Some(path.clone());
        cx.notify();
    });
    cx.update(|window, cx| {
        window.resize(gpui_kit::size(px(1440.), px(1000.)));
        window.render_frame(cx);
        window.click("open-settings", cx);
        window.render_frame(cx);
        assert!(window.find("settings-page").visible());
        window.click("processing-rate-0", cx);
        window.render_frame(cx);
        window.click("processing-precision-1", cx);
        window.render_frame(cx);
        window.click("processing-buffer-trigger", cx);
        window.render_frame(cx);
        window.click("settings-menu-item-6", cx);
        window.render_frame(cx);
        window.click("audio-backend-1", cx);
        window.render_frame(cx);
        assert!(window.try_find("default-input-mode-0").is_some());
        assert!(window.try_find("default-input-format-trigger").is_some());
        assert!(window.try_find("settings-apply").is_some());
    });
    view.update(cx, |shell, cx| {
        assert!(shell.settings.editor.global.dirty());
        assert_eq!(
            shell
                .state
                .read(cx)
                .snapshot
                .audio_settings
                .processing
                .sample_rate,
            48_000
        );
        assert_eq!(
            shell.preferences.values.audio.processing.sample_rate,
            48_000
        );
        assert!(!shell.state.read(cx).pending_request);
    });
    assert!(!path.exists());
    scroll_settings_to_bottom(cx);
    cx.update(|window, cx| window.click("settings-save", cx));
    settle_settings(&view, cx);
    view.update(cx, |shell, cx| {
        let state = shell.state.read(cx);
        assert_eq!(state.snapshot.phase, crate::service::SessionPhase::Idle);
        assert!(state.snapshot.active_audio_settings.is_none());
        assert_eq!(state.snapshot.audio_settings.backend, AudioBackend::Asio);
        assert_eq!(
            state.snapshot.audio_settings.processing.precision,
            ProcessingPrecision::F64
        );
        assert_eq!(state.snapshot.audio_settings.processing.block_frames, 4096);
        assert!(!shell.settings.editor.global.dirty());
        assert!(
            shell.project_io.message.is_none(),
            "a preferences write must not use the project status channel"
        );
        assert_eq!(
            shell.preferences.message,
            Some(crate::ui::shell::preferences::PreferenceMessage::Saved),
            "the completed preferences write reports its typed outcome"
        );
    });
    cx.update(|window, _| {
        assert_eq!(
            window
                .find("settings-preferences-message")
                .label()
                .map(str::to_owned),
            Some("Preferences saved".to_owned()),
            "Settings renders the preference outcome on its own row"
        );
        assert!(
            window.try_find("settings-project-message").is_none(),
            "the project row must stay empty when only preferences were written"
        );
    });
    assert_eq!(
        crate::project::load_preferences_at(&path)
            .unwrap()
            .audio
            .processing
            .sample_rate,
        44_100
    );
    // Density is an immediate preference: it applies on the click and
    // persists through the quiet write chain, with no Save in the path.
    cx.update(|window, cx| {
        window.click("settings-nav-interface", cx);
        window.click("density-1", cx);
    });
    cx.run_until_parked();
    view.update(cx, |shell, _| {
        assert_eq!(shell.chrome.density, super::Density::Compact);
        assert!(!shell.settings.editor.global.dirty());
        assert!(
            shell
                .settings
                .editor
                .global
                .feedback
                .as_ref()
                .is_none_or(|feedback| !feedback.is_error())
        );
    });
    assert_eq!(
        crate::project::load_preferences_at(&path).unwrap().density,
        crate::project::UiDensity::Compact
    );
    finish_service(runtime);
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

/// Meter ballistics moved from the mixer context menu into the Interface
/// page; the click applies immediately and persists through the quiet write
/// chain, same as before.
#[gpui_kit::test]
fn meter_preferences_apply_immediately_from_the_interface_page(cx: &mut gpui_kit::TestAppContext) {
    use crate::project::{MeterFalloff, PeakHold};
    let (view, cx, runtime) = test_shell(cx);
    let path = settings_test_path("meters");
    view.update(cx, |shell, cx| {
        shell.preferences.values = crate::project::AppPreferences::default();
        shell.preferences.path = Some(path.clone());
        cx.notify();
    });
    cx.update(|window, cx| {
        window.resize(gpui_kit::size(px(1440.), px(1000.)));
        window.render_frame(cx);
        window.click("open-settings", cx);
        window.click("settings-nav-interface", cx);
        window.render_frame(cx);
        window.click("meter-falloff-0", cx);
        window.render_frame(cx);
        window.click("peak-hold-0", cx);
    });
    cx.run_until_parked();
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.preferences.values.meters.falloff,
            MeterFalloff::Moderate
        );
        assert_eq!(shell.preferences.values.meters.peak_hold, PeakHold::Off);
        assert!(!shell.settings.editor.global.dirty());
    });
    let saved = crate::project::load_preferences_at(&path).unwrap();
    assert_eq!(saved.meters.falloff, MeterFalloff::Moderate);
    assert_eq!(saved.meters.peak_hold, PeakHold::Off);
    finish_service(runtime);
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

/// The restore-on-launch switch has no other UI; the toggle applies
/// immediately and persists like the other Interface preferences.
#[gpui_kit::test]
fn restore_last_project_switch_applies_immediately(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    let path = settings_test_path("restore");
    view.update(cx, |shell, cx| {
        shell.preferences.values = crate::project::AppPreferences::default();
        shell.preferences.path = Some(path.clone());
        cx.notify();
    });
    cx.update(|window, cx| {
        window.resize(gpui_kit::size(px(1440.), px(1000.)));
        window.render_frame(cx);
        window.click("open-settings", cx);
        window.click("settings-nav-interface", cx);
        window.render_frame(cx);
        window.click("settings-restore-project", cx);
    });
    cx.run_until_parked();
    view.update(cx, |shell, _| {
        assert!(shell.preferences.values.restore_last_project);
    });
    assert!(
        crate::project::load_preferences_at(&path)
            .unwrap()
            .restore_last_project
    );
    finish_service(runtime);
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[gpui_kit::test]
fn device_inspection_and_overrides_are_independent_from_candidate_bindings(
    cx: &mut gpui_kit::TestAppContext,
) {
    use super::settings::{Direction, Editor};
    let runtime = spawn_service();
    let handle = runtime.handle();
    let mut snapshot = (*initial_projection(&handle)).clone();
    std::sync::Arc::make_mut(&mut snapshot.catalog)
        .outputs
        .push(crate::service::DeviceRow {
            endpoint_id: "output-a".into(),
            name: "Studio output".into(),
        });
    let state = cx.new(|_| UiState::new(handle.clone(), std::sync::Arc::new(snapshot)));
    let (view, cx) = shell_with_state(cx, state);
    let path = settings_test_path("device");
    view.update(cx, |shell, cx| {
        shell.preferences.path = Some(path.clone());
        shell.set_page(pages::Page::Devices, cx);
    });
    let before = view.update(cx, |shell, cx| {
        (
            shell.state.read(cx).snapshot.graph.clone(),
            shell.state.read(cx).snapshot.phase,
        )
    });
    cx.update(|window, cx| {
        window.resize(gpui_kit::size(px(1440.), px(1000.)));
        window.render_frame(cx);
        // The device row itself opens the detail view (design 23 §3.2).
        window.click("device-row-output-a", cx);
        window.click("device-override", cx);
        window.click("device-output-rate-trigger", cx);
        window.render_frame(cx);
        window.click("settings-menu-item-4", cx);
        window.render_frame(cx);
        window.click("device-output-format-trigger", cx);
        window.render_frame(cx);
        window.click("settings-menu-item-2", cx);
        window.render_frame(cx);
        window.click("device-settings-save", cx);
    });
    settle_settings(&view, cx);
    view.update(cx, |shell, cx| {
        // Design 23: there is no selection ledger for an override to touch;
        // the graph itself is the invariant.
        assert_eq!(
            (
                shell.state.read(cx).snapshot.graph.clone(),
                shell.state.read(cx).snapshot.phase,
            ),
            before
        );
        assert_eq!(
            shell.state.read(cx).snapshot.phase,
            crate::service::SessionPhase::Idle
        );
        assert_eq!(
            shell
                .state
                .read(cx)
                .snapshot
                .audio_settings
                .output_overrides["output-a"]
                .sample_rate,
            Some(96_000)
        );
        assert_eq!(
            shell
                .state
                .read(cx)
                .snapshot
                .audio_settings
                .output_overrides["output-a"]
                .format,
            moiren_engine::audio_config::SampleFormat::Pcm24
        );
        assert!(
            shell
                .state
                .read(cx)
                .snapshot
                .audio_settings
                .input_overrides
                .is_empty()
        );
        // Dirty device A, then save a global default and an unrelated override.
        super::settings::device_stream_mut(
            &mut shell.settings.editor.device.audio,
            Direction::Output,
            "output-a",
        )
        .buffer_frames = Some(128);
        shell.settings.editor.global = shell.current_settings_draft(cx);
        shell.settings.editor.global.audio.output.sample_rate = Some(88_200);
        super::settings::device_stream_mut(
            &mut shell.settings.editor.global.audio,
            Direction::Input,
            "input-b",
        )
        .buffer_frames = Some(512);
        shell.save_audio_settings(Editor::Global, cx);
    });
    settle_settings(&view, cx);
    view.update(cx, |shell, cx| {
        shell.save_audio_settings(Editor::Device, cx)
    });
    settle_settings(&view, cx);
    let saved = crate::project::load_preferences_at(&path).unwrap();
    assert_eq!(saved.audio.output.sample_rate, Some(88_200));
    assert_eq!(
        saved.audio.output_overrides["output-a"].buffer_frames,
        Some(128)
    );
    assert_eq!(
        saved.audio.input_overrides["input-b"].buffer_frames,
        Some(512)
    );
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click("device-use-defaults", cx);
        window.click("device-settings-save", cx);
    });
    settle_settings(&view, cx);
    let saved = crate::project::load_preferences_at(&path).unwrap();
    assert!(!saved.audio.output_overrides.contains_key("output-a"));
    assert_eq!(saved.audio.effective_output("output-a"), saved.audio.output);
    assert!(saved.audio.input_overrides.contains_key("input-b"));
    finish_service(runtime);
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

struct SettingsConfirmationDriver {
    log: std::sync::Arc<std::sync::Mutex<Vec<crate::service::AppRequest>>>,
    confirm: std::sync::Arc<std::sync::atomic::AtomicBool>,
    fail: std::sync::Arc<std::sync::atomic::AtomicBool>,
    initialized: bool,
    awaiting: bool,
}

impl crate::service::ServiceDriver for SettingsConfirmationDriver {
    fn request(
        &mut self,
        context: &mut crate::service::ServiceContext,
        _: &mut crate::service::JobPool,
        request: crate::service::AppRequest,
    ) {
        use crate::service::AppRequest;
        self.log.lock().unwrap().push(request.clone());
        match request {
            AppRequest::SetAudioSettings(settings) => {
                context.set_audio_settings(settings);
            }
            AppRequest::SetAudioConfiguration { settings, profile } => {
                if context.set_audio_settings(settings) {
                    context.latency_profile = profile;
                }
            }
            AppRequest::SetLatencyProfile(profile) => context.latency_profile = profile,
            AppRequest::ApplyGraph => {
                if self.fail.load(std::sync::atomic::Ordering::Acquire) {
                    let generation = context.core.generation();
                    context.core.observe_execution_for_test(
                        generation,
                        false,
                        Some("The audio backend does not support this configuration".into()),
                    );
                    context.graph.stopped();
                    context.active_audio_settings = None;
                    context.active_latency_profile = None;
                } else {
                    let revision = context.graph.snapshot().candidate_revision;
                    context.graph.preparing(context.core.generation(), revision);
                    self.awaiting = true;
                }
            }
            _ => {}
        }
    }

    fn poll(
        &mut self,
        context: &mut crate::service::ServiceContext,
        _: &mut crate::service::JobPool,
        _: crate::service::RoundBudget,
    ) {
        if !self.initialized {
            self.initialized = true;
            let spec = crate::service::SessionSpec {
                source: crate::service::InputSelection::Tone { frequency_hz: 440. },
                output_endpoint_id: "fixture-output".into(),
                gain: 0.,
                pan: 0.,
                max_block_frames: 256,
            };
            context.graph.configure_session(&spec).unwrap();
            let generation = context.core.start(spec).unwrap();
            assert!(context.core.activated(generation));
            assert!(context.core.owner_started(generation));
            let revision = context.graph.snapshot().candidate_revision;
            context.graph.preparing(generation, revision);
            context.graph.running(generation, revision);
            context.active_audio_settings = Some(context.audio_settings.clone());
            context.active_latency_profile = Some(context.latency_profile);
        }
        if self.awaiting && self.confirm.load(std::sync::atomic::Ordering::Acquire) {
            self.awaiting = false;
            let revision = context.graph.snapshot().candidate_revision;
            let generation = context.core.generation();
            context
                .core
                .observe_execution_for_test(generation, true, None);
            context.graph.running(generation, revision);
            context.active_audio_settings = Some(context.audio_settings.clone());
            context.active_latency_profile = Some(context.latency_profile);
        }
    }

    fn begin_exit(
        &mut self,
        context: &mut crate::service::ServiceContext,
        _: &mut crate::service::JobPool,
    ) {
        if let Some(generation) = context.core.owner_generation() {
            context.core.owner_reaped(generation);
        }
    }

    fn is_drained(&self) -> bool {
        true
    }
}

#[gpui_kit::test]
fn settings_can_be_saved_again_after_audio_apply_fails(cx: &mut gpui_kit::TestAppContext) {
    use crate::service::{AppRequest, AudioLatencyProfile};
    use crate::ui::pages::settings::DraftFeedback;
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };
    cx.update(gpui_kit::init);
    let log = Arc::new(Mutex::new(Vec::new()));
    let confirm = Arc::new(AtomicBool::new(false));
    let fail = Arc::new(AtomicBool::new(false));
    let runtime = ServiceRuntime::spawn_with_driver(SettingsConfirmationDriver {
        log: log.clone(),
        confirm: confirm.clone(),
        fail: fail.clone(),
        initialized: false,
        awaiting: false,
    })
    .unwrap();
    let handle = runtime.handle();
    let snapshot = wait_for(Duration::from_secs(2), || {
        handle
            .try_snapshot()
            .filter(|snapshot| snapshot.phase == crate::service::SessionPhase::Running)
    });
    let state = cx.new(|_| UiState::new(handle.clone(), snapshot));
    let (view, cx) = shell_with_state(cx, state);
    let path = settings_test_path("restart");
    view.update(cx, |shell, _| shell.preferences.path = Some(path.clone()));
    cx.update(|window, cx| {
        window.resize(gpui_kit::size(px(1440.), px(900.)));
        window.render_frame(cx);
        window.click("open-settings", cx);
        window.render_frame(cx);
        window.click("processing-rate-3", cx);
        window.render_frame(cx);
    });
    scroll_settings_to_bottom(cx);
    cx.update(|window, cx| window.click("settings-save", cx));
    settle_settings(&view, cx);
    assert!(
        !log.lock()
            .unwrap()
            .iter()
            .any(|request| matches!(request, AppRequest::ApplyGraph))
    );
    view.update(cx, |shell, cx| {
        assert_eq!(
            shell
                .state
                .read(cx)
                .snapshot
                .active_audio_settings
                .as_ref()
                .unwrap()
                .processing
                .sample_rate,
            48_000
        );
        shell.settings.editor.global.profile = AudioLatencyProfile::Balanced;
    });
    cx.update(|window, cx| window.click("processing-rate-0", cx));
    scroll_settings_to_bottom(cx);
    cx.update(|window, cx| window.click("settings-save", cx));
    settle_settings(&view, cx);
    assert!(
        matches!(log.lock().unwrap().last(), Some(AppRequest::SetAudioConfiguration { settings, profile: AudioLatencyProfile::Balanced }) if settings.processing.sample_rate == 44_100)
    );
    let stored_rate = || {
        crate::project::load_preferences_at(&path)
            .unwrap()
            .audio
            .processing
            .sample_rate
    };
    assert_eq!(stored_rate(), 44_100);
    cx.update(|window, cx| window.click("settings-apply", cx));
    wait_until(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            let snapshot = &shell.state.read(cx).snapshot;
            snapshot.graph.pending_revision.is_some()
        })
    });
    view.update(cx, |shell, cx| {
        assert!(!shell.settings.editor.busy());
        assert_eq!(
            shell
                .state
                .read(cx)
                .snapshot
                .active_audio_settings
                .as_ref()
                .unwrap()
                .processing
                .sample_rate,
            48_000
        );
    });
    confirm.store(true, Ordering::Release);
    wait_until(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            let snapshot = &shell.state.read(cx).snapshot;
            snapshot.graph.pending_revision.is_none()
                && snapshot.active_latency_profile == Some(AudioLatencyProfile::Balanced)
        })
    });
    fail.store(true, Ordering::Release);
    cx.update(|window, cx| window.click("processing-rate-3", cx));
    scroll_settings_to_bottom(cx);
    cx.update(|window, cx| window.click("settings-save", cx));
    settle_settings(&view, cx);
    assert_eq!(stored_rate(), 96_000);
    cx.update(|window, cx| window.click("settings-apply", cx));
    wait_until(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell.state.read(cx).snapshot.phase == crate::service::SessionPhase::Failed
        })
    });
    view.update(cx, |shell, cx| {
        assert!(!shell.settings.editor.global.dirty());
        assert!(matches!(
            shell.settings.editor.global.feedback,
            Some(DraftFeedback::Saved)
        ));
        assert!(
            shell
                .state
                .read(cx)
                .snapshot
                .active_audio_settings
                .is_none()
        );
    });
    fail.store(false, Ordering::Release);
    cx.update(|window, cx| window.click("processing-rate-0", cx));
    scroll_settings_to_bottom(cx);
    cx.update(|window, cx| window.click("settings-save", cx));
    settle_settings(&view, cx);
    assert_eq!(stored_rate(), 44_100);
    cx.update(|window, cx| window.click("settings-apply", cx));
    wait_until(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            let snapshot = &shell.state.read(cx).snapshot;
            snapshot
                .active_audio_settings
                .as_ref()
                .is_some_and(|settings| settings.processing.sample_rate == 44_100)
        })
    });
    finish_service(runtime);
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}
