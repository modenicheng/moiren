//! Headless acceptance tests for the session menu, the status messages, and
//! the load/save/autosave paths.

use super::messages::{PersistedFailure, message_text_in};
use super::{Duration, ProjectDocument, ProjectMessage};
use crate::i18n::{ENGLISH, SIMPLIFIED_CHINESE};
use crate::i18n_test_support::zh;
use crate::service::SessionPhase;
use crate::ui::shell::test_harness::{
    finish_service, initial_projection, shell_with_state, spawn_service, test_shell, wait_until,
};
use crate::ui::{UiState, shell::desktop};
use gpui_kit::AppContext;

#[test]
fn project_message_text_flips_with_the_locale() {
    // Static sentences relabel; en is the literal fallback.
    assert_eq!(
        message_text_in(&ProjectMessage::Saved, ENGLISH),
        "Project saved"
    );
    assert_eq!(
        message_text_in(&ProjectMessage::Saved, SIMPLIFIED_CHINESE),
        zh("Project saved")
    );
    assert_eq!(
        message_text_in(&ProjectMessage::LoadRequested, SIMPLIFIED_CHINESE),
        zh("Project load requested")
    );
    // Interpolated payloads keep their data across the flip; only the
    // wrapper sentence relabels.
    let failed = ProjectMessage::NotLoaded {
        cause: "stale revision".into(),
    };
    assert_eq!(
        message_text_in(&failed, ENGLISH),
        "Project was not loaded: stale revision"
    );
    assert_eq!(
        message_text_in(&failed, SIMPLIFIED_CHINESE),
        zh("Project was not loaded: %{error}").replace("%{error}", "stale revision")
    );
    // A persisted failure: the closed variant drives the sentence.
    let too_large = ProjectMessage::Persisted(PersistedFailure::TooLarge {
        path: std::path::PathBuf::from("Z:/sets/live.moiren.json"),
    });
    assert_eq!(
        message_text_in(&too_large, ENGLISH),
        "Document Z:/sets/live.moiren.json exceeds the 32 MiB limit"
    );
    assert_eq!(
        message_text_in(&too_large, SIMPLIFIED_CHINESE),
        zh("Document %{path} exceeds the 32 MiB limit")
            .replace("%{path}", "Z:/sets/live.moiren.json")
    );
}

#[test]
fn preference_message_text_flips_with_the_locale() {
    use crate::ui::shell::preferences::PreferenceMessage;

    // Preference outcomes translate on their own channel, never through the
    // project status line.
    assert_eq!(
        PreferenceMessage::Saved.text_in(ENGLISH),
        "Preferences saved"
    );
    assert_eq!(
        PreferenceMessage::Saved.text_in(SIMPLIFIED_CHINESE),
        zh("Preferences saved")
    );
    assert_eq!(
        PreferenceMessage::DirectoryUnavailable.text_in(ENGLISH),
        "User configuration directory is unavailable"
    );
    let failed = PreferenceMessage::Failed {
        cause: "disk full".into(),
    };
    assert_eq!(
        failed.text_in(ENGLISH),
        "Could not save preferences: disk full"
    );
    assert_eq!(
        failed.text_in(SIMPLIFIED_CHINESE),
        zh("Could not save preferences: %{error}").replace("%{error}", "disk full")
    );
}

#[gpui_kit::test]
fn recovery_launch_shows_project_actions_and_can_continue_stopped(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (handle, _mailbox) = crate::service::ServiceMailbox::new(std::thread::current());
    let snapshot = handle.try_snapshot().unwrap();
    let state = cx.new(|_| UiState::new(handle, snapshot));
    cx.update(gpui_kit::init);
    let desktop = cx.new(|cx| {
        let mut desktop = desktop::Desktop::new(state.clone(), None, cx);
        desktop.state_path = None;
        // Desktop::new already loaded the developer's real window state by
        // the time state_path is cleared; drop the placement too so the test
        // stays hermetic (a maximized host window would hit the test
        // platform's unimplemented zoom() stub while opening the window).
        desktop.saved = crate::project::WindowState::default();
        desktop.startup = Some(crate::project::DesktopPreferences {
            preferences: Default::default(),
            preferences_path: None,
            autosave_path: None,
            corrupt_autosave_path: None,
            recovery: Some("project recovery fixture".into()),
        });
        desktop
    });
    cx.update(|cx| desktop.update(cx, |desktop, cx| desktop.show_window(cx).unwrap()));
    let window = cx.windows()[0];
    cx.update(|cx| {
        window
            .update(cx, |_, window, cx| {
                use gpui_kit::test::TestWindowExt;
                window.render_frame(cx);
                assert!(window.find("startup-recovery").visible());
                assert!(window.find("recovery-open-project").visible());
                window.click("recovery-continue", cx);
                window.render_frame(cx);
                assert!(window.try_find("startup-recovery").is_none());
            })
            .unwrap();
        assert_eq!(state.read(cx).snapshot.phase, SessionPhase::Idle);
    });
}

#[gpui_kit::test]
fn project_presentation_waits_for_service_and_maps_sparse_document_ids(
    cx: &mut gpui_kit::TestAppContext,
) {
    let runtime = spawn_service();
    let handle = runtime.handle();
    let snapshot = initial_projection(&handle);
    let mut document = ProjectDocument::from_parts(
        "Sparse template",
        &snapshot.graph.exports,
        &snapshot.graph.graph,
        &snapshot.graph.nodes,
    )
    .unwrap();
    let graph = document.graph.as_mut().unwrap();
    for node in &mut graph.nodes {
        node.id += 42;
    }
    for edge in &mut graph.edges {
        edge.source_node += 42;
        edge.destination_node += 42;
    }
    document.layout.nodes.push(crate::project::NodeLayout {
        node_id: 42,
        x: -80.,
        y: 120.,
        source_class: None,
    });
    let state = cx.new(|_| UiState::new(handle.clone(), snapshot));
    let (view, cx) = shell_with_state(cx, state);
    view.update(cx, |shell, cx| {
        shell
            .stage_project(document, "Sparse.moiren.json".into(), cx)
            .unwrap();
        assert_eq!(shell.project_io.name, "Untitled session");
        assert!(shell.project_io.pending.is_some());
    });
    wait_until(Duration::from_secs(2), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell.finish_project_load(cx);
            shell.project_io.pending.is_none()
        })
    });
    view.update(cx, |shell, cx| {
        assert_eq!(shell.project_io.name, "Sparse template");
        let source = shell.state.read(cx).snapshot.graph.graph.nodes()[0].id();
        assert_eq!(
            shell.graph_view.node_positions.get(&source),
            Some(&(-80., 120.))
        );
        assert!(!shell.project_io.busy);
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn project_load_completion_cancels_canvas_gestures(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    let handle = runtime.handle();
    let snapshot = initial_projection(&handle);
    let document = ProjectDocument::from_parts(
        "Loaded",
        &snapshot.graph.exports,
        &snapshot.graph.graph,
        &snapshot.graph.nodes,
    )
    .unwrap();
    view.update(cx, |shell, cx| {
        // A pan grab in flight when the load lands: the rubber-band
        // trigger is a drag running while the async load completes and
        // `apply_project_presentation` switches pages.
        shell.graph_gestures.pan_grab = Some((100., 100.));
        shell.sync_drag_demand();
        assert!(shell.drag_active());
        assert!(
            shell
                .stage_project(document, "Loaded.moiren.json".into(), cx)
                .is_ok()
        );
    });
    wait_until(Duration::from_secs(2), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell.finish_project_load(cx);
            shell.project_io.pending.is_none()
        })
    });
    view.update(cx, |shell, cx| {
        assert_eq!(
            shell.project_io.name, "Loaded",
            "the load must have applied"
        );
        assert!(
            shell.graph_gestures.pan_grab.is_none() && !shell.drag_active(),
            "the project apply path must cancel the in-flight gesture"
        );
        assert!(
            !shell.frames_wanted(cx),
            "the DRAG demand must not outlive the load"
        );
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn rejected_project_enqueue_preserves_current_name_and_layout(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    let handle = runtime.handle();
    let snapshot = initial_projection(&handle);
    let document = ProjectDocument::from_parts(
        "Rejected",
        &snapshot.graph.exports,
        &snapshot.graph.graph,
        &snapshot.graph.nodes,
    )
    .unwrap();
    finish_service(runtime);
    view.update(cx, |shell, cx| {
        let original = shell.state.read(cx).snapshot.graph.graph.nodes()[0].id();
        shell.graph_view.node_positions.insert(original, (10., 20.));
        assert!(
            shell
                .stage_project(document, "Rejected.moiren.json".into(), cx)
                .is_err()
        );
        assert_eq!(shell.project_io.name, "Untitled session");
        assert_eq!(
            shell.graph_view.node_positions.get(&original),
            Some(&(10., 20.))
        );
        assert!(shell.project_io.pending.is_none());
    });
}

#[gpui_kit::test]
fn project_processing_restores_without_starting_or_replacing_device_defaults(
    cx: &mut gpui_kit::TestAppContext,
) {
    use moiren_engine::audio_config::{ProcessingPrecision, ProcessingSettings, SampleFormat};

    let runtime = spawn_service();
    let handle = runtime.handle();
    let mut snapshot = (*initial_projection(&handle)).clone();
    snapshot.audio_settings.output.format = SampleFormat::Pcm24;
    snapshot.audio_settings.input.buffer_frames = Some(512);
    let hardware_defaults = snapshot.audio_settings.clone();
    let mut document = ProjectDocument::from_parts(
        "96k template",
        &snapshot.graph.exports,
        &snapshot.graph.graph,
        &snapshot.graph.nodes,
    )
    .unwrap();
    let processing = ProcessingSettings {
        sample_rate: 96_000,
        precision: ProcessingPrecision::F64,
        block_frames: 1024,
    };
    document.processing = Some(processing);
    let state = cx.new(|_| UiState::new(handle.clone(), std::sync::Arc::new(snapshot)));
    let (view, cx) = shell_with_state(cx, state);
    view.update(cx, |shell, cx| {
        shell.apply_project_presentation(&document, cx).unwrap();
    });
    wait_until(Duration::from_secs(2), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell.state.read(cx).snapshot.audio_settings.processing == processing
        })
    });
    view.update(cx, |shell, cx| {
        let state = shell.state.read(cx);
        assert_eq!(
            state.snapshot.audio_settings.output,
            hardware_defaults.output
        );
        assert_eq!(state.snapshot.audio_settings.input, hardware_defaults.input);
        assert!(state.snapshot.active_audio_settings.is_none());
        assert_eq!(state.snapshot.phase, crate::service::SessionPhase::Idle);
        assert_eq!(
            shell.project_document(cx).unwrap().processing,
            Some(processing)
        );
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn graph_edits_settle_into_the_autosave_file(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    let autosave_file = std::env::temp_dir().join(format!(
        "moiren-autosave-{}-{}.json",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
    ));
    view.update(cx, |shell, _| {
        shell.autosave.path = Some(autosave_file.clone());
    });
    let renamed = view.update(cx, |shell, cx| {
        let id = shell.state.read(cx).snapshot.graph.graph.nodes()[0].id();
        shell.state.update(cx, |state, _| {
            state.dispatch(crate::service::AppRequest::EditGraph(
                crate::service::GraphEdit::SetLabel {
                    node: id,
                    label: "Renamed by edit".into(),
                },
            ));
        });
        id
    });
    wait_until(Duration::from_secs(2), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell
                .state
                .read(cx)
                .snapshot
                .graph
                .node(renamed)
                .is_some_and(|node| node.label == "Renamed by edit")
        })
    });
    let start = std::time::Instant::now();
    view.update(cx, |shell, cx| {
        for tick in 0..30 {
            shell.poll_autosave_at(start + Duration::from_millis(tick * 33), cx);
        }
    });
    cx.run_until_parked();
    assert!(crate::project::load_autosave_at(&autosave_file).is_none());
    view.update(cx, |shell, cx| {
        for tick in 30..90 {
            shell.poll_autosave_at(start + Duration::from_millis(tick * 33), cx);
        }
    });
    // The test executor runs spawned work only when driven.
    cx.run_until_parked();
    let document = crate::project::load_autosave_at(&autosave_file)
        .expect("the debounce settle step wrote the autosave");
    let graph = document.graph.expect("the autosave carries the graph");
    assert!(
        graph
            .nodes
            .iter()
            .any(|node| node.label == "Renamed by edit")
    );
    // Design 23 §4.3: the graph carries every binding; a saved document
    // no longer writes a `session` section.
    assert!(document.session.is_none());
    let _ = std::fs::remove_file(&autosave_file);
    finish_service(runtime);
}

#[gpui_kit::test]
fn quitting_flushes_a_dirty_document_into_the_autosave_file(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    let autosave_file = std::env::temp_dir().join(format!(
        "moiren-autosave-{}-{}.json",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
    ));
    view.update(cx, |shell, _| {
        shell.autosave.path = Some(autosave_file.clone());
    });
    let mut flush = None;
    view.update(cx, |shell, cx| {
        // A presentation-only change (camera pan) still dirties the
        // document, so the quit path must flush it.
        shell.graph_view.camera.pan_x = 128.0;
        flush = shell.autosave_flush(cx);
        assert!(flush.is_some(), "a dirty document must flush on quit");
    });
    cx.run_until_parked();
    let document = crate::project::load_autosave_at(&autosave_file)
        .expect("the quit flush wrote the autosave");
    assert_eq!(document.layout.camera_x, 128.0);
    drop(flush);
    let _ = std::fs::remove_file(&autosave_file);
    finish_service(runtime);
}

#[gpui_kit::test]
fn remembering_a_project_file_empties_the_stale_recovery_slot(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    let autosave_file = std::env::temp_dir().join(format!(
        "moiren-autosave-{}-{}.json",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
    ));
    view.update(cx, |shell, _| {
        shell.autosave.path = Some(autosave_file.clone());
    });
    // A stale autosave from an earlier editing session sits in the slot.
    view.update(cx, |shell, cx| {
        let document = shell.project_document(cx).unwrap();
        crate::project::save_autosave_at(&autosave_file, &document).unwrap();
    });
    assert!(crate::project::load_autosave_at(&autosave_file).is_some());
    // Opening or saving the project (both end in remember_project_file)
    // must empty the slot before the next launch can restore from it.
    view.update(cx, |shell, cx| {
        shell.remember_project_file(cx);
    });
    cx.run_until_parked();
    assert!(
        crate::project::load_autosave_at(&autosave_file).is_none(),
        "remembering the project file must empty the recovery slot"
    );
    // A clean quit right after writes nothing back: the state is already
    // persisted at its source.
    let flush = view.update(cx, |shell, cx| shell.autosave_flush(cx));
    assert!(flush.is_none(), "the persisted state needs no quit flush");
    assert!(crate::project::load_autosave_at(&autosave_file).is_none());
    let _ = std::fs::remove_file(&autosave_file);
    finish_service(runtime);
}

#[gpui_kit::test]
fn an_in_flight_stale_write_cannot_resurrect_the_cleared_slot(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    let autosave_file = std::env::temp_dir().join(format!(
        "moiren-autosave-{}-{}.json",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
    ));
    view.update(cx, |shell, _| {
        shell.autosave.path = Some(autosave_file.clone());
    });
    // Remember the project while an autosave write is still in flight:
    // the removal must chain behind the write, so the older document
    // lands first and then the file is gone for good.
    view.update(cx, |shell, cx| {
        shell.graph_view.camera.pan_x = 96.0;
        shell.autosave_write_now(cx).unwrap();
        shell.remember_project_file(cx);
    });
    cx.run_until_parked();
    assert!(
        crate::project::load_autosave_at(&autosave_file).is_none(),
        "the chained removal must follow the in-flight write"
    );
    let _ = std::fs::remove_file(&autosave_file);
    finish_service(runtime);
}

#[gpui_kit::test]
fn project_menu_lists_recents_and_closes_on_outside_press_and_escape(
    cx: &mut gpui_kit::TestAppContext,
) {
    use gpui_kit::{
        Modifiers, MouseButton, VisualTestContext, point, px, size, test::TestWindowExt,
    };

    fn render(cx: &mut VisualTestContext) {
        cx.update(|window, cx| window.render_frame(cx));
    }

    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1200.), px(800.))));
    view.update(cx, |shell, cx| {
        // Seeded preferences, no disk round trip: the menu lists the
        // quick-switch targets it was given.
        shell.preferences.values.recent_projects = vec![
            std::path::PathBuf::from("Z:/sets/live.moiren.json"),
            std::path::PathBuf::from("Z:/sets/rehearsal.moiren.json"),
        ];
        shell.chrome.project_menu = true;
        cx.notify();
    });
    render(cx);
    cx.update(|window, _| {
        assert!(window.find("project-popover").visible());
        assert!(window.find("recent-project-0").visible());
        assert!(window.find("recent-project-1").visible());
    });
    // A press on the workspace far from the popover closes the menu.
    let outside = point(px(1000.), px(700.));
    cx.simulate_mouse_down(outside, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(outside, MouseButton::Left, Modifiers::default());
    view.update(cx, |shell, _| assert!(!shell.chrome.project_menu));
    render(cx);
    cx.update(|window, _| assert!(window.try_find("project-popover").is_none()));
    // Reopened, Escape closes it too.
    view.update(cx, |shell, cx| {
        shell.chrome.project_menu = true;
        cx.notify();
    });
    render(cx);
    cx.update(|window, _| assert!(window.find("project-popover").visible()));
    cx.simulate_keystrokes("escape");
    view.update(cx, |shell, _| assert!(!shell.chrome.project_menu));
    render(cx);
    cx.update(|window, _| assert!(window.try_find("project-popover").is_none()));
    finish_service(runtime);
}

#[gpui_kit::test]
fn project_popover_reports_the_project_channel_only(cx: &mut gpui_kit::TestAppContext) {
    use crate::ui::shell::preferences::PreferenceMessage;
    use gpui_kit::{VisualTestContext, px, size, test::TestWindowExt};

    fn render(cx: &mut VisualTestContext) {
        cx.update(|window, cx| window.render_frame(cx));
    }

    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1200.), px(800.))));
    view.update(cx, |shell, cx| {
        // A finished preferences write sits on its own channel; the Project
        // popover must not claim it as project news.
        shell.preferences.message = Some(PreferenceMessage::Saved);
        shell.chrome.project_menu = true;
        cx.notify();
    });
    render(cx);
    cx.update(|window, _| {
        assert!(window.find("project-popover").visible());
        assert!(
            window.try_find("project-status-message").is_none(),
            "a preferences write must not borrow the project status line"
        );
    });
    view.update(cx, |shell, cx| {
        shell.project_io.message = Some(ProjectMessage::Saved);
        cx.notify();
    });
    render(cx);
    cx.update(|window, _| {
        assert_eq!(
            window
                .find("project-status-message")
                .label()
                .map(str::to_owned),
            Some("Project saved".to_owned()),
            "the popover still reports real project events"
        );
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn continuing_after_corrupt_autosave_quarantines_it_and_reenables_autosave(
    cx: &mut gpui_kit::TestAppContext,
) {
    let dir = std::env::temp_dir().join(format!(
        "moiren-corrupt-autosave-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let autosave = dir.join("autosave.moiren.json");
    std::fs::write(&autosave, b"{broken").unwrap();

    let (handle, _mailbox) = crate::service::ServiceMailbox::new(std::thread::current());
    let snapshot = handle.try_snapshot().unwrap();
    let state = cx.new(|_| UiState::new(handle, snapshot));
    cx.update(gpui_kit::init);
    let desktop = cx.new(|cx| {
        let mut desktop = desktop::Desktop::new(state.clone(), None, cx);
        desktop.state_path = None;
        desktop.saved = crate::project::WindowState::default();
        desktop.startup = Some(crate::project::DesktopPreferences {
            preferences: Default::default(),
            preferences_path: None,
            autosave_path: None,
            corrupt_autosave_path: Some(autosave.clone()),
            recovery: Some("invalid JSON in autosave".into()),
        });
        desktop
    });
    cx.update(|cx| desktop.update(cx, |desktop, cx| desktop.show_window(cx).unwrap()));
    let window = cx.windows()[0];
    cx.update(|cx| {
        window
            .update(cx, |_, window, cx| {
                use gpui_kit::test::TestWindowExt;
                window.render_frame(cx);
                assert!(window.find("startup-recovery").visible());
                window.click("recovery-continue", cx);
                window.render_frame(cx);
                assert!(window.try_find("startup-recovery").is_none());
            })
            .unwrap();
    });
    assert!(!autosave.exists(), "corrupt autosave should be moved aside");
    let quarantined: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with("autosave.corrupt-"))
        })
        .collect();
    assert_eq!(quarantined.len(), 1, "corrupt contents must be preserved");
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
fn statusbar_surfaces_autosave_failure_and_opens_project_menu(cx: &mut gpui_kit::TestAppContext) {
    use gpui_kit::{VisualTestContext, px, size, test::TestWindowExt};

    fn render(cx: &mut VisualTestContext) {
        cx.update(|window, cx| window.render_frame(cx));
    }

    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1200.), px(800.))));
    render(cx);
    cx.update(|window, _| {
        assert!(window.try_find("statusbar-autosave-error").is_none());
    });
    view.update(cx, |shell, cx| {
        shell.project_io.message = Some(ProjectMessage::AutoSaveFailed {
            cause: "disk full".into(),
        });
        cx.notify();
    });
    render(cx);
    cx.update(|window, cx| {
        assert!(window.find("statusbar-autosave-error").visible());
        window.click("statusbar-autosave-error", cx);
    });
    render(cx);
    cx.update(|window, _| {
        assert!(window.find("project-popover").visible());
    });
    finish_service(runtime);
}

/// Continuing after a corrupt autosave re-enables the session's recovery
/// slot: once the broken file is quarantined, the next graph edit debounces
/// into a fresh autosave at the original path.
#[gpui_kit::test]
fn quarantined_autosave_slot_takes_the_next_session_write(cx: &mut gpui_kit::TestAppContext) {
    let dir = std::env::temp_dir().join(format!(
        "moiren-autosave-quarantine-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let autosave = dir.join("autosave.moiren.json");
    std::fs::write(&autosave, b"{broken").unwrap();

    let (view, cx, runtime) = test_shell(cx);
    view.update(cx, |shell, cx| {
        // The shared harness clears both slots; install the corrupt recovery
        // slot exactly as startup hands it to the shell.
        shell.autosave.path = None;
        shell.autosave.corrupt_path = Some(autosave.clone());
        shell.quarantine_corrupt_autosave(cx);
        assert_eq!(
            shell.autosave.path.as_deref(),
            Some(autosave.as_path()),
            "the session autosave slot is enabled again"
        );
        assert!(shell.autosave.corrupt_path.is_none());
    });
    assert!(!autosave.exists(), "the corrupt slot was moved aside");
    let quarantined: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("autosave.corrupt-"))
        })
        .collect();
    assert_eq!(quarantined.len(), 1);
    assert_eq!(std::fs::read(&quarantined[0]).unwrap(), b"{broken".to_vec());

    let renamed = view.update(cx, |shell, cx| {
        let id = shell.state.read(cx).snapshot.graph.graph.nodes()[0].id();
        shell.state.update(cx, |state, _| {
            state.dispatch(crate::service::AppRequest::EditGraph(
                crate::service::GraphEdit::SetLabel {
                    node: id,
                    label: "Saved after quarantine".into(),
                },
            ));
        });
        id
    });
    wait_until(Duration::from_secs(2), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell
                .state
                .read(cx)
                .snapshot
                .graph
                .node(renamed)
                .is_some_and(|node| node.label == "Saved after quarantine")
        })
    });
    let start = std::time::Instant::now();
    view.update(cx, |shell, cx| {
        for tick in 0..90 {
            shell.poll_autosave_at(start + Duration::from_millis(tick * 33), cx);
        }
    });
    cx.run_until_parked();
    let document = crate::project::load_autosave_at(&autosave)
        .expect("the re-enabled slot takes the next autosave write");
    let graph = document.graph.expect("the autosave carries the graph");
    assert!(
        graph
            .nodes
            .iter()
            .any(|node| node.label == "Saved after quarantine")
    );
    let _ = std::fs::remove_dir_all(&dir);
    finish_service(runtime);
}

/// A background autosave write that fails on disk surfaces in the workspace
/// status bar — not only in the Project popover — and shows the failed
/// message channel until a later write succeeds or the user saves.
#[gpui_kit::test]
fn failed_autosave_write_surfaces_in_the_status_bar(cx: &mut gpui_kit::TestAppContext) {
    use gpui_kit::test::TestWindowExt;

    // A directory at the slot's path makes the atomic rename fail.
    let dir = std::env::temp_dir().join(format!(
        "moiren-autosave-failure-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let slot = dir.join("autosave.moiren.json");
    std::fs::create_dir(&slot).unwrap();

    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, cx| window.render_frame(cx));
    let id = view.update(cx, |shell, cx| {
        shell.autosave.path = Some(slot.clone());
        let id = shell.state.read(cx).snapshot.graph.graph.nodes()[0].id();
        shell.state.update(cx, |state, _| {
            state.dispatch(crate::service::AppRequest::EditGraph(
                crate::service::GraphEdit::SetLabel {
                    node: id,
                    label: "Autosave will fail".into(),
                },
            ));
        });
        id
    });
    wait_until(Duration::from_secs(2), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell
                .state
                .read(cx)
                .snapshot
                .graph
                .node(id)
                .is_some_and(|node| node.label == "Autosave will fail")
        })
    });
    let start = std::time::Instant::now();
    view.update(cx, |shell, cx| {
        for tick in 0..40 {
            shell.poll_autosave_at(start + Duration::from_millis(tick * 33), cx);
        }
    });
    cx.run_until_parked();
    view.update(cx, |shell, cx| {
        // The next poll settles the completed failed write.
        shell.poll_autosave_at(start + Duration::from_secs(2), cx);
        assert!(
            matches!(
                &shell.project_io.message,
                Some(ProjectMessage::AutoSaveFailed { .. })
            ),
            "a failed write must set the autosave failure message, got {:?}",
            shell.project_io.message
        );
    });
    cx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.find("statusbar-autosave-error").visible(),
            "the failure is visible in the workspace status bar"
        );
    });
    let _ = std::fs::remove_dir_all(&dir);
    finish_service(runtime);
}
