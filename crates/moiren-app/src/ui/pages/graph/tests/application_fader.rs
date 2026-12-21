//! The application rows' volume readout and wheel: Windows stores one scalar
//! per session, the row shows it as the inspector's whole percent, and the
//! wheel over the row's fader steps that one session without scrolling the
//! list or panning the canvas.

use super::*;
use crate::service::{AppRequest, VadApplicationValue, VadApplicationWrite};

/// The row's fader center in window space, from the live prepaint frame.
fn row_fader(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    index: usize,
) -> (Point<Pixels>, moiren_core::graph::NodeId, u64, f32) {
    let frame = view.read_with(cx, |shell, _| shell.graph_view.canvas_frame.read().unwrap());
    let (source, layout) = frame
        .world
        .nodes
        .iter()
        .zip(&frame.nodes)
        .find(|(node, _)| node.vad_playback.is_some())
        .expect("the virtual input card is on screen");
    let row = layout.application_row(
        source.application_rows.len(),
        index,
        frame.scroll_for(source),
    );
    (
        frame.window_rect(row.fader).center(),
        source.node_id.expect("a bound card has a node id"),
        source
            .application_generation
            .expect("a bound card has a generation"),
        layout.scale,
    )
}

fn wheel(cx: &mut VisualTestContext, position: Point<Pixels>, lines: f32) {
    cx.simulate_event(ScrollWheelEvent {
        position,
        delta: ScrollDelta::Lines(point(0., lines)),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
    });
}

fn touchpad(cx: &mut VisualTestContext, position: Point<Pixels>, phase: TouchPhase, dy: f32) {
    cx.simulate_event(ScrollWheelEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
        modifiers: Modifiers::default(),
        touch_phase: phase,
    });
}

fn volume_writes(view: &Entity<StudioShell>, cx: &mut VisualTestContext) -> usize {
    view.read_with(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .dispatched
            .iter()
            .filter(|request| {
                matches!(
                    request,
                    AppRequest::WriteVadApplication(VadApplicationWrite {
                        value: VadApplicationValue::Volume(_),
                        ..
                    })
                )
            })
            .count()
    })
}

fn desktop_rows(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
) -> Vec<moiren_windows_sessions::session_mixer::ApplicationSession> {
    view.read_with(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .vad_sessions
            .as_ref()
            .expect("the fixture has sessions")
            .get("Desktop audio")
            .expect("the fixture's first input")
            .rows
            .clone()
    })
}

/// Three more rows make the application list overflow its four-row window,
/// so the wheel can move it without clamping at once.
fn extend_desktop_rows(view: &Entity<StudioShell>, cx: &mut VisualTestContext) {
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            let snapshot = Arc::make_mut(&mut state.snapshot);
            let sessions = Arc::make_mut(snapshot.vad_sessions.as_mut().unwrap());
            let desktop = sessions.get_mut("Desktop audio").unwrap();
            let base = desktop.rows[0].clone();
            for index in 0..3 {
                let mut row = base.clone();
                row.key = format!("extra-{index}");
                row.name = Some(format!("Extra {index}"));
                row.instances = vec![row.key.clone()];
                desktop.rows.push(row);
            }
        });
    });
    render(cx);
}

/// A known scalar is the inspector's whole percent; muted, mixed and
/// unknown rows keep the labels the readback already gave them.
#[gpui_kit::test]
fn application_rows_read_a_known_session_volume_as_percent(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, _) = virtual_input_shell(cx, 0);
    let rows = desktop_rows(&view, cx);
    let text = |row| {
        super::super::vad_sessions::application_volume_text_in(row, crate::i18n::SIMPLIFIED_CHINESE)
            .into_owned()
    };
    assert_eq!(text(&rows[0]), "84%");
    assert_eq!(text(&rows[3]), crate::i18n_test_support::zh("Muted"));

    let mut mixed = rows[0].clone();
    mixed.volume = None;
    mixed.mixed = true;
    assert_eq!(text(&mixed), crate::i18n_test_support::zh("Mixed volumes"));

    let mut unknown = rows[0].clone();
    unknown.volume = None;
    unknown.mixed = false;
    assert_eq!(text(&unknown), "—");
    assert_eq!(super::super::vad_sessions::volume_text(0.), "0%");
    assert_eq!(super::super::vad_sessions::volume_text(1.), "100%");
    finish_service(runtime);
}

/// One wheel notch on a row's fader steps that session's known scalar by one
/// percent through the existing write request; it neither scrolls the list
/// nor pans the canvas, and a muted row still steps.
#[gpui_kit::test]
fn wheeling_a_row_fader_steps_only_that_session(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, _) = virtual_input_shell(cx, 0);
    let (fader, node, generation, _) = row_fader(&view, cx, 0);
    let before = view.read_with(cx, |shell, _| shell.graph_view.canvas_frame.read().unwrap());
    let camera = before.camera;
    let offset = before.scroll_for(
        before
            .world
            .nodes
            .iter()
            .find(|card| card.node_id == Some(node))
            .unwrap(),
    );
    let writes = volume_writes(&view, cx);
    cx.simulate_mouse_move(fader, None, Modifiers::default());
    wheel(cx, fader, 3.);

    let sent = view.update(cx, |shell, cx| {
        shell.state.read(cx).dispatched.last().cloned()
    });
    let Some(AppRequest::WriteVadApplication(VadApplicationWrite {
        endpoint,
        generation: sent_generation,
        instances,
        value: VadApplicationValue::Volume(gain),
        ..
    })) = sent
    else {
        panic!("the row fader wheel sends a session volume");
    };
    assert_eq!(endpoint, "Desktop audio");
    assert_eq!(sent_generation, generation);
    assert_eq!(instances, vec!["browser".to_owned()]);
    assert!(
        (gain - 0.85).abs() < 1e-6,
        "one notch is one percent: {gain}"
    );
    assert_eq!(volume_writes(&view, cx), writes + 1);

    render(cx);
    let after = view.read_with(cx, |shell, _| shell.graph_view.canvas_frame.read().unwrap());
    assert_eq!(after.camera, camera, "the wheel must not pan or zoom");
    let after_card = after
        .world
        .nodes
        .iter()
        .find(|card| card.node_id == Some(node))
        .unwrap();
    assert_eq!(
        after.scroll_for(after_card),
        offset,
        "the wheel must not scroll the list"
    );

    // The muted row keeps its label but its scalar still steps: muting is
    // orthogonal to the session volume on Windows.
    let (muted_fader, _, _, _) = row_fader(&view, cx, 3);
    wheel(cx, muted_fader, -3.);
    let sent = view.update(cx, |shell, cx| {
        shell.state.read(cx).dispatched.last().cloned()
    });
    let Some(AppRequest::WriteVadApplication(VadApplicationWrite {
        value: VadApplicationValue::Volume(gain),
        ..
    })) = sent
    else {
        panic!("a muted row still steps its session volume");
    };
    assert!((gain - 0.74).abs() < 1e-6, "one notch down: {gain}");
    finish_service(runtime);
}

/// A wheel over the list away from a fader keeps the current 60 px per line
/// travel; the new fader ownership must not change the list's distance.
#[gpui_kit::test]
fn wheeling_the_list_keeps_its_existing_scroll_distance(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, _) = virtual_input_shell(cx, 0);
    extend_desktop_rows(&view, cx);
    let frame = view.read_with(cx, |shell, _| shell.graph_view.canvas_frame.read().unwrap());
    let (source, layout) = frame
        .world
        .nodes
        .iter()
        .zip(&frame.nodes)
        .find(|(node, _)| node.vad_playback.is_some())
        .unwrap();
    let node = source.node_id.unwrap();
    let camera = frame.camera;
    let row = layout.application_row(source.application_rows.len(), 0, frame.scroll_for(source));
    // Above the fader, inside the first row: the row's label region.
    let label = frame.window_rect(row.bounds).origin + point(px(60.), px(2.));
    let writes = volume_writes(&view, cx);
    cx.simulate_mouse_move(label, None, Modifiers::default());
    wheel(cx, label, -1.);
    assert_eq!(
        volume_writes(&view, cx),
        writes,
        "the label region scrolls the list, never a session volume"
    );

    render(cx);
    let after = view.read_with(cx, |shell, _| shell.graph_view.canvas_frame.read().unwrap());
    let after_card = after
        .world
        .nodes
        .iter()
        .find(|card| card.node_id == Some(node))
        .unwrap();
    let expected = 60. / layout.scale;
    assert!(
        (after.scroll_for(after_card) - expected).abs() < 0.01,
        "a one-line wheel keeps the existing 60/scale travel: {} != {expected}",
        after.scroll_for(after_card)
    );
    assert_eq!(after.camera, camera);
    finish_service(runtime);
}

/// A precision gesture that starts on the list keeps the list's ownership
/// when it later crosses a row fader: inertia never retargets to the fader.
#[gpui_kit::test]
fn a_list_gesture_crossing_the_fader_never_steps_the_session(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, _) = virtual_input_shell(cx, 0);
    extend_desktop_rows(&view, cx);
    let frame = view.read_with(cx, |shell, _| shell.graph_view.canvas_frame.read().unwrap());
    let (source, layout) = frame
        .world
        .nodes
        .iter()
        .zip(&frame.nodes)
        .find(|(node, _)| node.vad_playback.is_some())
        .unwrap();
    let node = source.node_id.unwrap();
    let camera = frame.camera;
    let row = layout.application_row(source.application_rows.len(), 0, frame.scroll_for(source));
    let label = frame.window_rect(row.bounds).origin + point(px(60.), px(2.));
    let fader = frame.window_rect(row.fader).center();
    let writes = volume_writes(&view, cx);
    cx.simulate_mouse_move(label, None, Modifiers::default());
    touchpad(cx, label, TouchPhase::Started, -10.);
    touchpad(cx, fader, TouchPhase::Moved, -10.);
    assert_eq!(
        volume_writes(&view, cx),
        writes,
        "a list gesture that reaches the fader must not step it"
    );

    render(cx);
    let after = view.read_with(cx, |shell, _| shell.graph_view.canvas_frame.read().unwrap());
    let after_card = after
        .world
        .nodes
        .iter()
        .find(|card| card.node_id == Some(node))
        .unwrap();
    let expected = 20. / layout.scale;
    assert!(
        (after.scroll_for(after_card) - expected).abs() < 0.01,
        "both gesture events scroll the list: {} != {expected}",
        after.scroll_for(after_card)
    );
    assert_eq!(after.camera, camera);
    finish_service(runtime);
}

/// The press, the inspector slider and the wheel share one gate: an
/// unreadable row and a mixed row (no single scalar to step) stay untouched.
#[gpui_kit::test]
fn a_mixed_or_unreadable_row_ignores_the_wheel(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, _) = virtual_input_shell(cx, 0);
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            let snapshot = Arc::make_mut(&mut state.snapshot);
            let sessions = Arc::make_mut(snapshot.vad_sessions.as_mut().unwrap());
            let desktop = sessions.get_mut("Desktop audio").unwrap();
            desktop.rows[0].volume = None;
            desktop.rows[0].mixed = true;
        });
    });
    render(cx);
    let (mixed_fader, _, _, _) = row_fader(&view, cx, 0);
    let writes = volume_writes(&view, cx);
    wheel(cx, mixed_fader, 3.);
    assert_eq!(volume_writes(&view, cx), writes, "mixed has no scalar");

    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            let snapshot = Arc::make_mut(&mut state.snapshot);
            let sessions = Arc::make_mut(snapshot.vad_sessions.as_mut().unwrap());
            sessions.get_mut("Desktop audio").unwrap().error = Some("fixture read".into());
        });
    });
    render(cx);
    let (unreadable_fader, _, _, _) = row_fader(&view, cx, 0);
    wheel(cx, unreadable_fader, 3.);
    assert_eq!(
        volume_writes(&view, cx),
        writes,
        "an unreadable endpoint must not take a write"
    );
    finish_service(runtime);
}

/// Fractional notches from a fine wheel stay fractions of the one-percent
/// step, and the scalar clamps at both ends.
#[gpui_kit::test]
fn row_volume_wheel_keeps_fine_wheel_fractions_and_clamps() {
    let step = super::super::vad_sessions::VOLUME_STEP;
    let step_volume = super::super::virtual_apps::wheel_volume;
    assert!((step_volume(0.84, 1.) - 0.85).abs() < 1e-6);
    assert!((step_volume(0.84, -1.) - 0.83).abs() < 1e-6);
    assert!(
        (step_volume(0.84, 0.25) - 0.8425).abs() < 1e-6,
        "step is {step}"
    );
    assert_eq!(step_volume(0.995, 1.), 1.);
    assert_eq!(step_volume(0.0, -1.), 0.);
}
