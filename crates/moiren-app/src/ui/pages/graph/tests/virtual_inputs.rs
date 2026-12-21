#[cfg(windows)]
use super::*;

#[cfg(windows)]
#[gpui_kit::test]
fn virtual_input_rows_own_their_drag_fader_and_clip_gestures(cx: &mut gpui_kit::TestAppContext) {
    use super::super::graph_canvas_view::fader_clip_bounds;
    use super::super::virtual_apps::{RowControl, RowPress, row_axis};
    use crate::ui::shell::capture::virtual_inputs;

    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1024.), px(720.))));
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        shell.graph_view.camera = Camera {
            pan_x: 100.,
            pan_y: 60.,
            zoom: 0.8,
            adjusted: true,
        };
        shell.state.update(cx, |state, _| {
            state.snapshot =
                Arc::new(virtual_inputs::snapshot(state.snapshot.as_ref().clone(), false).unwrap());
        });
        let snapshot = &shell.state.read(cx).snapshot;
        let source = snapshot.graph.exports[0].binding.unwrap();
        let destination = snapshot.graph.exports[1].binding.unwrap();
        shell.graph_view.node_positions.insert(source, (20., 90.));
        shell
            .graph_view
            .node_positions
            .insert(destination, (20., 395.));
        for (index, node) in snapshot
            .graph
            .graph
            .nodes()
            .iter()
            .filter(|node| node.id() != source && node.id() != destination)
            .enumerate()
        {
            shell
                .graph_view
                .node_positions
                .insert(node.id(), (600., 90. + index as f32 * 130.));
        }
        cx.notify();
    });
    settle_panels(cx);
    render(cx);
    let frame = view.read_with(cx, |shell, _| shell.graph_view.canvas_frame.read().unwrap());
    let mut inputs = frame
        .world
        .nodes
        .iter()
        .zip(&frame.nodes)
        .filter(|(node, _)| node.vad_playback.is_some());
    let (source, layout) = inputs.next().unwrap();
    let (_, destination) = inputs.next().unwrap();
    let row = layout.application_row(source.application_rows.len(), 0, 0.);
    let handle = frame.window_rect(row.handle).center();
    let dial = frame.window_rect(row.fader);
    let clip = fader_clip_bounds(dial, row_axis(&frame, row, layout.scale), layout.scale).center();
    let drop = frame.window_rect(destination.header).center();
    let press = |cx: &mut VisualTestContext, position| {
        cx.simulate_mouse_move(position, None, Modifiers::default());
        cx.simulate_mouse_down(position, MouseButton::Left, Modifiers::default());
    };
    let up = |cx: &mut VisualTestContext, position| {
        cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());
    };
    press(cx, handle);
    cx.simulate_mouse_move(drop, Some(MouseButton::Left), Modifiers::default());
    view.read_with(cx, |shell, _| {
        assert_eq!(
            shell
                .graph_gestures
                .application
                .as_ref()
                .and_then(|gesture| gesture.lifted())
                .map(|lifted| lifted.device()),
            source.vad_playback
        );
        assert!(shell.graph_gestures.node_drag.is_none());
        assert!(shell.graph_gestures.pan_grab.is_none());
        assert!(shell.graph_gestures.connection_drag.is_none());
    });
    cx.simulate_keystrokes("escape");
    up(cx, drop);
    view.read_with(cx, |shell, cx| {
        assert!(shell.graph_gestures.application.is_none());
        assert!(!shell.state.read(cx).pending_request);
    });
    let fader_press = super::super::virtual_apps::press(&view);
    let axis = row_axis(&frame, row, layout.scale);
    let center = dial.center();
    let hit = frame.hit_test((f32::from(center.x), f32::from(center.y)));
    assert!(
        matches!(
            hit,
            Some(super::super::graph_canvas::HitTarget::Application {
                control: RowControl::Gain,
                ..
            })
        ),
        "hit {hit:?} at {center:?} in {row:?}"
    );
    cx.simulate_mouse_move(center, None, Modifiers::default());
    cx.update(|window, cx| {
        fader_press(
            RowPress {
                device: source.vad_playback.unwrap(),
                generation: source.application_generation.unwrap(),
                row: 0,
                control: RowControl::Gain,
                axis,
                grab: point(0., 0.),
            },
            window,
            cx,
        );
    });
    view.read_with(cx, |shell, _| {
        assert!(shell.graph_gestures.application.is_some());
        assert!(
            shell
                .graph_gestures
                .application
                .as_ref()
                .unwrap()
                .lifted()
                .is_none()
        );
        assert!(shell.graph_gestures.node_drag.is_none());
    });
    up(cx, dial.center());
    press(cx, clip);
    view.read_with(cx, |shell, _| {
        assert!(shell.graph_gestures.application.is_none());
        assert!(shell.graph_gestures.node_drag.is_none());
    });
    up(cx, clip);
    let stale_generation = source.application_generation.unwrap();
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            let snapshot = Arc::make_mut(&mut state.snapshot);
            let sessions = Arc::make_mut(snapshot.vad_sessions.as_mut().unwrap());
            let source = sessions.get_mut("Desktop audio").unwrap();
            source.generation += 1;
            source.rows.swap(0, 1);
        });
    });
    // A press that still carries the generation its row was painted at must
    // not start a gesture: the session it names is gone. The request is made
    // explicit here because the pointer path reads the last painted frame,
    // which any repaint before the press would have refreshed.
    cx.update(|window, cx| {
        super::super::virtual_apps::press(&view)(
            RowPress {
                device: source.vad_playback.unwrap(),
                generation: stale_generation,
                row: 0,
                control: RowControl::Handle,
                axis: row_axis(&frame, row, layout.scale),
                grab: point(0., 0.),
            },
            window,
            cx,
        );
    });
    view.read_with(cx, |shell, _| {
        assert!(shell.graph_gestures.application.is_none());
        assert!(shell.graph_gestures.node_drag.is_none());
    });
    render(cx);
    let before = view.read_with(cx, |shell, _| shell.graph_view.canvas_frame.read().unwrap());
    let source_index = before
        .world
        .nodes
        .iter()
        .position(|node| node.vad_playback == source.vad_playback)
        .unwrap();
    let before_layout = &before.nodes[source_index];
    let position = before
        .window_rect(before_layout.application_list())
        .center();
    cx.simulate_mouse_move(position, None, Modifiers::default());
    cx.simulate_event(ScrollWheelEvent {
        position,
        delta: ScrollDelta::Lines(point(0., -1.)),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
    });
    render(cx);
    let after = view.read_with(cx, |shell, _| shell.graph_view.canvas_frame.read().unwrap());
    assert!(after.scroll_for(&after.world.nodes[source_index]) > 0.);
    assert_eq!(after.camera, before.camera);
    assert_eq!(after.nodes[source_index].meter, before_layout.meter);
    assert_eq!(
        after.nodes[source_index].knobs[0].dial,
        before_layout.knobs[0].dial
    );

    let bar = format!("scrollbar-application-list-{}", source.id);
    let short_bar =
        format!("scrollbar-application-list-{}", before.world.nodes.iter()
        .find(|node| node.vad_playback.is_some() && node.vad_playback != source.vad_playback)
        .unwrap().id);
    let track = cx.update(|window, _| {
        assert!(
            window
                .try_find(gpui_kit::SharedString::from(short_bar))
                .is_none()
        );
        window.find(gpui_kit::SharedString::from(bar)).bounds()
    });
    // The wheel put the list at the bottom. Grab the lower part of the
    // thumb and move it to the top without touching the canvas or faders.
    let grab = point(track.center().x, track.bottom() - track.size.height / 4.);
    let release = point(grab.x, track.top());
    press(cx, grab);
    cx.simulate_mouse_move(release, Some(MouseButton::Left), Modifiers::default());
    up(cx, release);
    render(cx);
    let dragged = view.read_with(cx, |shell, _| shell.graph_view.canvas_frame.read().unwrap());
    assert_eq!(dragged.scroll_for(&dragged.world.nodes[source_index]), 0.);
    assert_eq!(dragged.camera, before.camera);
    finish_service(runtime);
}

/// Shell over the virtual-input fixture with `Desktop audio`'s first
/// `live_rows` rows' meters replaced by live meters; returns their
/// publishers in row order so the tests can drive the rows' audio. The
/// snapshot phase is pinned to Idle: the session is stopped, so these
/// rows' motion is the only frame source the shell has.
#[cfg(windows)]
pub(super) fn virtual_input_shell(
    cx: &mut gpui_kit::TestAppContext,
    live_rows: usize,
) -> (
    Entity<StudioShell>,
    &mut gpui_kit::VisualTestContext,
    crate::service::ServiceRuntime,
    Vec<moiren_windows_sessions::session_mixer::ApplicationPublisher>,
) {
    use crate::project::{MeterFalloff, PeakHold};
    use moiren_windows_sessions::session_mixer::ApplicationMeter;

    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1024.), px(720.))));
    let mut publishers = Vec::new();
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        shell.graph_view.camera = Camera {
            pan_x: 100.,
            pan_y: 60.,
            zoom: 0.8,
            adjusted: true,
        };
        // Ballistics preferences are pinned: the developer's real
        // configuration must not shape these assertions.
        shell.preferences.values.meters.falloff = MeterFalloff::Fast;
        shell.preferences.values.meters.peak_hold = PeakHold::HalfSecond;
        shell.state.update(cx, |state, _| {
            let mut snapshot = crate::ui::shell::capture::virtual_inputs::snapshot(
                state.snapshot.as_ref().clone(),
                false,
            )
            .unwrap();
            snapshot.phase = crate::service::SessionPhase::Idle;
            let sessions = Arc::make_mut(snapshot.vad_sessions.as_mut().unwrap());
            let desktop = sessions.get_mut("Desktop audio").unwrap();
            for row in desktop.rows.iter_mut().take(live_rows) {
                let (meter, publisher) = ApplicationMeter::from_publisher();
                row.meter = Some(meter);
                publishers.push(publisher);
            }
            state.snapshot = Arc::new(snapshot);
        });
        let snapshot = &shell.state.read(cx).snapshot;
        let source = snapshot.graph.exports[0].binding.unwrap();
        let destination = snapshot.graph.exports[1].binding.unwrap();
        shell.graph_view.node_positions.insert(source, (20., 90.));
        shell
            .graph_view
            .node_positions
            .insert(destination, (20., 395.));
        for (index, node) in snapshot
            .graph
            .graph
            .nodes()
            .iter()
            .filter(|node| node.id() != source && node.id() != destination)
            .enumerate()
        {
            shell
                .graph_view
                .node_positions
                .insert(node.id(), (600., 90. + index as f32 * 130.));
        }
        cx.notify();
    });
    settle_panels(cx);
    render(cx);
    (view, cx, runtime, publishers)
}

/// Drives application-row pumps until the shell stops wanting frames.
#[cfg(windows)]
fn pump_until_application_rest(view: &Entity<StudioShell>, cx: &mut gpui_kit::VisualTestContext) {
    wait_until(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell.update_application_meters(cx);
        });
        // `MeterDisplay::poll` reads the real clock; the deadline-bounded
        // poll keeps pumping until the staleness migration parks the rows.
        !view.read_with(cx, |shell, cx| shell.frames_wanted(cx))
    });
}

#[cfg(windows)]
#[gpui_kit::test]
fn application_row_follows_the_shared_ballistics(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, publishers) = virtual_input_shell(cx, 1);
    let publisher = &publishers[0];
    // One audible window: the first window a ballistics set ever sees snaps
    // every layer, so the pump that reads it shows bar and marker at the
    // peak, exactly as a node meter's first window does.
    publisher.publish([(0.8, 0.5); 2], 480);
    view.update(cx, |shell, cx| {
        shell.update_application_meters(cx);
    });
    view.read_with(cx, |shell, _| {
        let view = shell.metering.application_views[0].1;
        let levels = view
            .levels
            .expect("the live row shows its first window's readings");
        assert!(
            (levels[0].bar - 0.8).abs() < 0.001,
            "the first window snaps the bar: {}",
            levels[0].bar
        );
        assert!(
            (levels[0].marker - 0.8).abs() < 0.001,
            "the first window snaps the marker: {}",
            levels[0].marker
        );
    });
    // One silent window, the real interval before the next pump: the bar
    // has started falling at the falloff preference while the marker is
    // still inside its hold — the shared ballistics, not a static echo of
    // the raw reading. The interval is a deadline-bounded poll.
    publisher.publish([(0., 0.); 2], 480);
    let read_at = Instant::now() + Duration::from_millis(20);
    wait_until(Duration::from_secs(1), || Instant::now() >= read_at);
    view.update(cx, |shell, cx| {
        shell.update_application_meters(cx);
    });
    view.read_with(cx, |shell, _| {
        let view = shell.metering.application_views[0].1;
        let levels = view.levels.expect("the live row keeps its readings");
        assert!(levels[0].bar < 0.8, "the bar decays: {}", levels[0].bar);
        assert!(
            (levels[0].marker - 0.8).abs() < 0.001,
            "the marker still holds the peak: {}",
            levels[0].marker
        );
    });
    finish_service(runtime);
}

#[cfg(windows)]
#[gpui_kit::test]
fn application_rows_rest_and_stop_frames(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, publishers) = virtual_input_shell(cx, 1);
    let publisher = &publishers[0];
    // One audible window arms the loop (the session is idle, so the
    // application rows' motion is the only frame source there is).
    publisher.publish([(0.5, 0.1); 2], 480);
    view.update(cx, |shell, cx| {
        shell.update_application_meters(cx);
        assert!(
            shell.frames_wanted(cx),
            "a moving application row arms the frame loop"
        );
    });
    // The stream stops publishing: once the last window goes stale the row
    // rests and the frames stop with it.
    pump_until_application_rest(&view, cx);
    // And one fresh window re-arms the loop again.
    publisher.publish([(0.5, 0.1); 2], 480);
    view.update(cx, |shell, cx| {
        shell.update_application_meters(cx);
        assert!(
            shell.frames_wanted(cx),
            "a fresh window re-arms the frame loop"
        );
    });
    finish_service(runtime);
}

#[cfg(windows)]
#[gpui_kit::test]
fn a_stopped_session_keeps_application_frames_armed(cx: &mut gpui_kit::TestAppContext) {
    use crate::service::SessionPhase;

    // The helper pins the snapshot phase to Idle: `frames_eligible` is
    // false and the engine-side `meters_in_motion` demand is gated behind
    // it, so this pin is exactly the stage's claim that application frames
    // do not depend on the session phase.
    let (view, cx, runtime, publishers) = virtual_input_shell(cx, 1);
    publishers[0].publish([(0.6, 0.3); 2], 480);
    view.update(cx, |shell, cx| {
        assert_eq!(
            shell.state.read(cx).snapshot.phase,
            SessionPhase::Idle,
            "the fixture session is stopped"
        );
        shell.update_application_meters(cx);
        assert!(
            shell.frames_wanted(cx),
            "application audio keeps frames armed while the session is stopped"
        );
    });
    finish_service(runtime);
}

#[cfg(windows)]
#[gpui_kit::test]
fn silent_application_windows_do_not_notify(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, publishers) = virtual_input_shell(cx, 1);
    let publisher = &publishers[0];
    // Audible once, then the stream stops publishing: the row decays, goes
    // stale, and rests on `—`. That clean state is what published silence
    // must not move.
    publisher.publish([(0.5, 0.1); 2], 480);
    view.update(cx, |shell, cx| {
        shell.update_application_meters(cx);
    });
    pump_until_application_rest(&view, cx);
    // The first silent window moves the row from `—` to its zero bars — a
    // real visible change, notified once. Everything after it moves
    // nothing: silence keeps publishing, and a published silence never
    // repaints an at-rest row.
    publisher.publish([(0., 0.); 2], 480);
    let first = view.update(cx, |shell, cx| shell.update_application_meters(cx));
    publisher.publish([(0., 0.); 2], 480);
    let second = view.update(cx, |shell, cx| shell.update_application_meters(cx));
    publisher.publish([(0., 0.); 2], 480);
    let third = view.update(cx, |shell, cx| shell.update_application_meters(cx));
    assert!(
        first,
        "the stale-to-zero transition is a visible change and notifies"
    );
    assert!(
        !second && !third,
        "silent windows after the first move nothing ({second}, {third})"
    );
    finish_service(runtime);
}

#[cfg(windows)]
#[gpui_kit::test]
fn a_scrolled_out_row_keeps_its_clip_and_drops_its_frames(cx: &mut gpui_kit::TestAppContext) {
    use crate::service::{VadApplicationMoveResult, VadApplicationMoveStatus};
    use moiren_engine::node::VirtualEndpointId;

    let (view, cx, runtime, publishers) = virtual_input_shell(cx, 2);
    let (clipping, playing) = (&publishers[0], &publishers[1]);
    // Row 0 clips and plays; row 1 plays. Both are live and moving.
    clipping.publish([(1.2, 0.5); 2], 480);
    playing.publish([(0.6, 0.3); 2], 480);
    view.update(cx, |shell, cx| {
        shell.update_application_meters(cx);
        assert!(shell.frames_wanted(cx));
    });
    let row_ids = view.read_with(cx, |shell, _| {
        shell
            .metering
            .application_views
            .iter()
            .take(2)
            .map(|(id, _)| *id)
            .collect::<Vec<_>>()
    });
    // Take row 0 out of the painted set the way a scroll-out presents to
    // the pump: the session row stays in the snapshot, but the card's
    // application rows no longer include it (inactive + an applied move,
    // which is exactly `visible_rows`' hiding rule).
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            let snapshot = Arc::make_mut(&mut state.snapshot);
            let sessions = Arc::make_mut(snapshot.vad_sessions.as_mut().unwrap());
            let desktop = sessions.get_mut("Desktop audio").unwrap();
            desktop.rows[0].active = false;
            let moves = Arc::make_mut(&mut snapshot.vad_application_moves);
            moves.insert(
                (VirtualEndpointId::from_bytes([1; 16]), "browser".to_owned()),
                VadApplicationMoveResult {
                    target: VirtualEndpointId::from_bytes([2; 16]),
                    status: VadApplicationMoveStatus::Applied,
                },
            );
        });
    });
    render(cx);
    // The remaining live row goes silent and rests; the loop must stop.
    pump_until_application_rest(&view, cx);
    // Fresh audio on the scrolled-out row changes nothing the pump paints:
    // it is not read, so it cannot arm frames, and its display state
    // freezes rather than clearing — its clip lamp keeps burning.
    clipping.publish([(0.5, 0.2); 2], 480);
    let changed = view.update(cx, |shell, cx| shell.update_application_meters(cx));
    view.read_with(cx, |shell, cx| {
        assert!(
            !shell.frames_wanted(cx),
            "a scrolled-out row must not pin frames"
        );
        assert!(
            !changed,
            "a scrolled-out row's fresh window must not notify: {changed}"
        );
        let entry = shell
            .metering
            .application_displays
            .get(&row_ids[0])
            .expect("the scrolled-out row keeps its display state");
        assert!(
            entry.clips.clips().first().copied().unwrap_or(false),
            "the clip lamp survives the scroll-out"
        );
        assert!(
            entry.display.levels().is_some(),
            "the scrolled-out row's readings freeze instead of clearing"
        );
    });
    finish_service(runtime);
}

#[cfg(windows)]
#[gpui_kit::test]
fn application_drag_lifts_the_row_at_its_grab_offset(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, _) = virtual_input_shell(cx, 0);
    let frame = view.read_with(cx, |shell, _| shell.graph_view.canvas_frame.read().unwrap());
    let (source, layout) = frame
        .world
        .nodes
        .iter()
        .zip(&frame.nodes)
        .find(|(node, _)| node.vad_playback.is_some())
        .unwrap();
    let source_device = source.vad_playback.unwrap();
    let destination = frame
        .world
        .nodes
        .iter()
        .zip(&frame.nodes)
        .find(|(node, _)| {
            node.vad_playback
                .is_some_and(|device| device != source_device)
        })
        .unwrap()
        .1;
    let row = layout.application_row(source.application_rows.len(), 0, 0.);
    let row_origin = frame.window_rect(row.bounds).origin;
    let handle = frame.window_rect(row.handle).center();
    // The press sits half a handle in from the row's left edge and exactly
    // on its vertical center: the lifted row must keep that point under
    // the pointer.
    let expected_grab = point(
        f32::from(handle.x - row_origin.x),
        f32::from(handle.y - row_origin.y),
    );
    let drop = frame.window_rect(destination.header).center();
    let press = |cx: &mut VisualTestContext, position| {
        cx.simulate_mouse_move(position, None, Modifiers::default());
        cx.simulate_mouse_down(position, MouseButton::Left, Modifiers::default());
    };
    let up = |cx: &mut VisualTestContext, position| {
        cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());
    };
    press(cx, handle);
    // One pixel along: the gesture exists but the row has not lifted.
    cx.simulate_mouse_move(
        point(handle.x + px(1.), handle.y),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    view.read_with(cx, |shell, _| {
        let gesture = shell
            .graph_gestures
            .application
            .as_ref()
            .expect("the handle holds a gesture");
        assert!(
            gesture.lifted().is_none(),
            "a sub-threshold move keeps the row in place"
        );
    });
    cx.simulate_mouse_move(drop, Some(MouseButton::Left), Modifiers::default());
    view.read_with(cx, |shell, cx| {
        let lifted = shell
            .graph_gestures
            .application
            .as_ref()
            .and_then(|gesture| gesture.lifted())
            .expect("the row lifted past the threshold");
        assert_eq!(lifted.device(), source_device);
        assert_eq!(lifted.row(), source.application_rows[0]);
        assert!(lifted.is_for(
            source_device,
            source.application_generation.unwrap(),
            "browser"
        ));
        assert_eq!(lifted.generation(), source.application_generation.unwrap());
        assert!((lifted.grab().x - expected_grab.x).abs() < 0.01);
        assert!((lifted.grab().y - expected_grab.y).abs() < 0.01);
        assert!(!shell.state.read(cx).pending_request);
    });
    cx.simulate_keystrokes("escape");
    up(cx, drop);
    view.read_with(cx, |shell, cx| {
        assert!(shell.graph_gestures.application.is_none());
        assert!(!shell.state.read(cx).pending_request);
    });
    // The hint names where a release lands, and only a real target counts.
    assert_eq!(
        super::super::virtual_apps::drop_hint(Some("Voice chat"), true),
        super::super::virtual_apps::DropHint::MoveTo("Voice chat")
    );
    assert_eq!(
        super::super::virtual_apps::drop_hint(None, true),
        super::super::virtual_apps::DropHint::PutBack
    );
    assert_eq!(
        super::super::virtual_apps::drop_hint(None, false),
        super::super::virtual_apps::DropHint::MoveElsewhere
    );
    finish_service(runtime);
}

/// The icon press toggles the row's Windows session mute through the same
/// write channel as the volume: the first press mutes, and once the readback
/// says muted the next press unmutes. The ledger asserts what the press
/// actually sent; the greyed icon follows that same readback.
#[cfg(windows)]
#[gpui_kit::test]
fn application_icon_press_sends_a_mute_and_a_second_press_unmutes(
    cx: &mut gpui_kit::TestAppContext,
) {
    use crate::service::{AppRequest, VadApplicationValue, VadApplicationWrite};

    let (view, cx, runtime, _) = virtual_input_shell(cx, 0);
    let frame = view.read_with(cx, |shell, _| shell.graph_view.canvas_frame.read().unwrap());
    let (source, layout) = frame
        .world
        .nodes
        .iter()
        .zip(&frame.nodes)
        .find(|(node, _)| node.vad_playback.is_some())
        .unwrap();
    let row = layout.application_row(source.application_rows.len(), 0, 0.);
    let icon = frame.window_rect(row.icon).center();
    let press = |cx: &mut VisualTestContext, position| {
        cx.simulate_mouse_move(position, None, Modifiers::default());
        cx.simulate_mouse_down(position, MouseButton::Left, Modifiers::default());
    };
    let up = |cx: &mut VisualTestContext, position| {
        cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());
    };
    press(cx, icon);
    up(cx, icon);
    let first = view.update(cx, |shell, cx| {
        shell.state.read(cx).dispatched.last().cloned()
    });
    assert!(
        matches!(
            first,
            Some(AppRequest::WriteVadApplication(VadApplicationWrite {
                value: VadApplicationValue::Mute(true),
                ..
            }))
        ),
        "the icon press sends a mute: {first:?}"
    );
    // Windows answers: the row's readback now says muted, which is both what
    // greys the icon and what makes the next press a request to unmute.
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            let snapshot = Arc::make_mut(&mut state.snapshot);
            let sessions = Arc::make_mut(snapshot.vad_sessions.as_mut().unwrap());
            sessions.get_mut("Desktop audio").unwrap().rows[0].muted = true;
        });
    });
    press(cx, icon);
    up(cx, icon);
    let second = view.update(cx, |shell, cx| {
        shell.state.read(cx).dispatched.last().cloned()
    });
    assert!(
        matches!(
            second,
            Some(AppRequest::WriteVadApplication(VadApplicationWrite {
                value: VadApplicationValue::Mute(false),
                ..
            }))
        ),
        "a second press unmutes: {second:?}"
    );
    finish_service(runtime);
}
