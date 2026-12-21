use super::*;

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
