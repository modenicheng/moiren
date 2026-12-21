// Mixer tests: fader drags, wheel editing, and readout value editors.
use super::support::*;
use super::*;

/// A small press-drag on the fader must track the pointer: the thumb moves a
/// couple of pixels, the confirmed publishes land mid-drag, the release
/// commits — and the value never snaps to the rail (−inf). Regression for a
/// probabilistic mapping fault where a tiny drag ended at digital silence.
#[gpui_kit::test]
fn mixer_fader_small_drag_tracks_the_pointer_and_never_snaps_to_silence(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    crate::ui::shell::test_harness::settle_panels(cx);
    let node = view.update(cx, |shell, _| shell.mixer.presentation.order[0]);
    // Start from unity (0 dB): thumb at FaderScale position 0.24.
    let start_value = 1. - FaderScale::position(1.);
    let slider = view.read_with(cx, |shell, _| {
        shell.mixer.presentation.faders[&node].state.clone()
    });
    cx.update(|window, cx| {
        slider.update(cx, |slider, cx| slider.set_value(start_value, window, cx))
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let (thumb_x, thumb_y) = view.update(cx, |shell, cx| {
        let bounds = shell.mixer.presentation.faders[&node]
            .state
            .read(cx)
            .bounds();
        (
            bounds.center().x,
            bounds.top() + bounds.size.height * FaderScale::position(1.),
        )
    });
    let press = point(thumb_x, thumb_y);
    cx.simulate_mouse_down(press, MouseButton::Left, Modifiers::default());
    // Four small downward moves with frames in between: publishes land
    // mid-drag exactly as they do on a real machine.
    for step in 0..4 {
        cx.simulate_mouse_move(
            press + point(px(0.), px(2. * (step as f32) + 2.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
        });
    }
    // Mid-drag sanity: the value tracks downward, never the rail.
    let mid_value = view.update(cx, |shell, cx| {
        shell.mixer.presentation.faders[&node]
            .state
            .read(cx)
            .value()
            .end()
    });
    assert!(
        mid_value > 0.5 && mid_value < start_value,
        "mid-drag value {mid_value} must track between unity and the rail"
    );
    cx.simulate_mouse_up(
        press + point(px(0.), px(10.)),
        MouseButton::Left,
        Modifiers::default(),
    );
    let released = view.read_with(cx, |shell, cx| {
        shell.mixer.presentation.faders[&node]
            .state
            .read(cx)
            .value()
            .end()
    });
    assert!(
        released > 0.5 && released < start_value,
        "the release must land between unity and the rail, got {released}"
    );
    // The dispatch rides the mailbox: until a poll consumes the published
    // confirmation, the UI snapshot still holds an older gain, and every
    // rendered frame runs the snapshot write-back. The thumb must hold the
    // user's value through that window instead of snapping back.
    for _ in 0..3 {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let held = view.read_with(cx, |shell, cx| {
            shell.mixer.presentation.faders[&node]
                .state
                .read(cx)
                .value()
                .end()
        });
        assert_eq!(
            held, released,
            "the thumb left the released value before confirmation"
        );
    }
    // A stale publication — the release echo race: a revision the UI has
    // not seen, built before the service consumed the release, so it still
    // carries an older gain. The revision fence must keep it off the thumb
    // entirely; without it the thumb snapped back by the last dispatch
    // tick's travel and forward again on the next publish (design 22 R1).
    view.update(cx, |shell, cx| {
        let stale_gain = shell
            .state
            .read(cx)
            .snapshot
            .graph
            .node(node)
            .unwrap()
            .mixer
            .gain;
        shell.state.update(cx, |state, _| {
            let snapshot = std::sync::Arc::make_mut(&mut state.snapshot);
            let graph = std::sync::Arc::make_mut(&mut snapshot.graph);
            graph.candidate_revision += 1;
            if let Some(entry) = graph.nodes.iter_mut().find(|entry| entry.id == node) {
                entry.mixer.gain = stale_gain;
            }
        });
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let shielded = view.read_with(cx, |shell, cx| {
        shell.mixer.presentation.faders[&node]
            .state
            .read(cx)
            .value()
            .end()
    });
    assert_eq!(
        shielded, released,
        "a stale publication pulled the just-released thumb back"
    );
    poll(&view, cx);
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let (final_value, final_db) = view.update(cx, |shell, cx| {
        let value = shell.mixer.presentation.faders[&node]
            .state
            .read(cx)
            .value()
            .end();
        let gain = shell
            .state
            .read(cx)
            .snapshot
            .graph
            .node(node)
            .unwrap()
            .mixer
            .gain;
        (value, 20. * gain.log10())
    });
    assert!(
        final_value > 0.5,
        "a small drag must not land on the rail (value {final_value}, {final_db} dB)"
    );
    assert!(
        (-6. ..=0.01).contains(&final_db),
        "a ~10px drag from unity landed at {final_db} dB"
    );
    finish_service(runtime);
}

/// The fader readout renders the slider's own value while the slider leads
/// the snapshot (design 22 D1): mid-drag and after the release until the
/// service confirms it, the number tracks the thumb instead of trailing it
/// by a round trip; the confirmation then swaps in the published gain
/// without moving the number, because the edit dispatched exactly that gain.
#[gpui_kit::test]
fn fader_readout_tracks_the_thumb_until_the_service_confirms_it(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    settle_panels(cx);
    let node = view.update(cx, |shell, _| shell.mixer.presentation.order[0]);
    // (readout, published, the thumb's own) gains.
    let gains = |view: &Entity<StudioShell>, cx: &mut VisualTestContext| {
        view.read_with(cx, |shell, cx| {
            let slot = &shell.mixer.presentation.faders[&node];
            let published = shell
                .state
                .read(cx)
                .snapshot
                .graph
                .node(node)
                .expect("strip node")
                .mixer
                .gain;
            let own = FaderScale::gain(1. - slot.state.read(cx).value().end());
            (
                fader_readout_gain(Some(slot), published, cx),
                published,
                own,
            )
        })
    };
    let (readout, published, _) = gains(&view, cx);
    assert_eq!(
        readout, published,
        "at rest the readout is the published gain"
    );
    let press = view.update(cx, |shell, cx| {
        let slider = shell.mixer.presentation.faders[&node].state.read(cx);
        let bounds = slider.bounds();
        point(
            bounds.center().x,
            bounds.top() + bounds.size.height * (1. - slider.value().end()),
        )
    });
    cx.simulate_mouse_down(press, MouseButton::Left, Modifiers::default());
    // The first move past the threshold starts the drag; the second one
    // moves the value.
    for travel in [12., 24.] {
        cx.simulate_mouse_move(
            press + point(px(0.), px(travel)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
    }
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let (readout, published, own) = gains(&view, cx);
    assert_eq!(readout, own, "mid-drag the readout shows the thumb's value");
    assert_ne!(readout, published, "not the published gain it left behind");
    cx.simulate_mouse_up(
        press + point(px(0.), px(24.)),
        MouseButton::Left,
        Modifiers::default(),
    );
    let (released, published, own) = gains(&view, cx);
    assert_eq!(
        released, own,
        "until the service confirms the release, the readout keeps the thumb's value"
    );
    assert_ne!(released, published);
    poll(&view, cx);
    let (confirmed, published, _) = gains(&view, cx);
    assert_eq!(
        confirmed, published,
        "confirmed: the readout is the published gain"
    );
    assert_eq!(
        confirmed, released,
        "the confirmation must not move the number"
    );
    finish_service(runtime);
}

/// A drag that pauses must land its last value one frame later, with the
/// button still down (design 22 D4). The fixed 33 ms dispatch interval
/// this replaced flushed a stashed value only on the next move past the
/// interval or at release, so the service sat on an older gain — and,
/// with the readout showing the thumb, on a different number than the
/// one on screen — for as long as the user held the fader still.
#[gpui_kit::test]
fn a_paused_fader_drag_lands_its_last_value_at_the_next_frame(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    settle_panels(cx);
    let node = view.update(cx, |shell, _| shell.mixer.presentation.order[0]);
    let press = view.update(cx, |shell, cx| {
        let slider = shell.mixer.presentation.faders[&node].state.read(cx);
        let bounds = slider.bounds();
        point(
            bounds.center().x,
            bounds.top() + bounds.size.height * (1. - slider.value().end()),
        )
    });
    // The press dispatches at once and arms the frame boundary. The moves
    // then arrive together inside one frame, as a fast pointer's do: the
    // first starts the drag, the next two change the value and only stash.
    cx.simulate_mouse_down(press, MouseButton::Left, Modifiers::default());
    cx.update(|window, cx| {
        for travel in [12., 18., 24.] {
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: press + point(px(0.), px(travel)),
                    pressed_button: Some(MouseButton::Left),
                    modifiers: Modifiers::default(),
                }),
                cx,
            );
        }
    });
    // Hold still: frames keep coming, the pointer does not move.
    cx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
    });
    poll(&view, cx);
    let (gain, thumb) = view.read_with(cx, |shell, cx| {
        (
            shell
                .state
                .read(cx)
                .snapshot
                .graph
                .node(node)
                .expect("strip node")
                .mixer
                .gain,
            shell.mixer.presentation.faders[&node]
                .state
                .read(cx)
                .value()
                .end(),
        )
    });
    assert_eq!(
        gain,
        FaderScale::gain(1. - thumb),
        "the held drag's value must reach the service before release"
    );
    cx.simulate_mouse_up(
        press + point(px(0.), px(24.)),
        MouseButton::Left,
        Modifiers::default(),
    );
    finish_service(runtime);
}

/// A fader drag whose view unmounts mid-gesture must not pin the write-back
/// stand-down (issue #81). The kit delivers `SliderEvent::Release` only
/// through the slider element's own mouse-up listeners, so a strip that
/// unmounts while the button stays held — here a page switch to Graph —
/// never sees the closing mouse-up and nothing synthesizes a Release for it.
/// `SliderSlot.dragging` then sticks true: the snapshot write-back in
/// `sync_slider_range` stays suppressed, the thumb freezes at the drag value
/// and edits to the same gain from other surfaces stop following the strip,
/// until the user drags that fader again. The page switch must cancel the
/// drag exactly as it cancels canvas gestures.
#[gpui_kit::test]
fn a_fader_drag_interrupted_by_a_page_switch_reopens_the_write_back(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    settle_panels(cx);
    let node = view.update(cx, |shell, _| shell.mixer.presentation.order[0]);
    let press = view.update(cx, |shell, cx| {
        let slider = shell.mixer.presentation.faders[&node].state.read(cx);
        let bounds = slider.bounds();
        point(
            bounds.center().x,
            bounds.top() + bounds.size.height * (1. - slider.value().end()),
        )
    });
    cx.simulate_mouse_down(press, MouseButton::Left, Modifiers::default());
    for travel in [12., 24.] {
        cx.simulate_mouse_move(
            press + point(px(0.), px(travel)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
    }
    cx.update(|window, cx| window.draw(cx).clear(cx));
    view.read_with(cx, |shell, _| {
        assert!(
            shell.mixer.presentation.faders[&node].dragging.get(),
            "the drag must be in flight before the page switch"
        );
    });
    // Switch pages while the button stays held: the strip unmounts, and the
    // kit's element-scoped release listeners unmount with it.
    view.update(cx, |shell, cx| shell.set_page(Page::Graph, cx));
    cx.update(|window, cx| window.render_frame(cx));
    // The closing mouse-up lands wherever the pointer now is — the Graph
    // page. The slot must not keep its drag armed: nothing else can clear
    // the flag, and the write-back stays suppressed across every page.
    cx.simulate_mouse_up(
        press + point(px(0.), px(24.)),
        MouseButton::Left,
        Modifiers::default(),
    );
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| state.poll());
    });
    view.read_with(cx, |shell, _| {
        assert!(
            !shell.mixer.presentation.faders[&node].dragging.get(),
            "a drag whose view unmounted must not keep the write-back suppressed"
        );
    });
    // Back on the Mixer, the strip must follow the snapshot again: an edit
    // through the service (the tray flyout and inspector paths edit the same
    // gain this way) moves the thumb once the write-back reopened.
    view.update(cx, |shell, cx| shell.set_page(Page::Mixer, cx));
    poll(&view, cx);
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.edit_mixer(node, |mixer| mixer.gain = 0.25)
        });
    });
    poll(&view, cx);
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let (thumb, expected) = view.read_with(cx, |shell, cx| {
        (
            shell.mixer.presentation.faders[&node]
                .state
                .read(cx)
                .value()
                .end(),
            1. - FaderScale::position(0.25),
        )
    });
    assert!(
        (thumb - expected).abs() < 0.0001,
        "the thumb must follow the published gain again, got {thumb} vs {expected}"
    );
    finish_service(runtime);
}

/// A touchpad pan over a fader must repaint the thumb on every frame
/// (design 22 D0). The pan writes the slider state, and that notification
/// rebuilds the strip's cached panel. The 33 ms nested-rebuild throttle
/// this replaced let only one rebuild through per 33 ms, so a pan arriving
/// at display rate showed the thumb at about 30 fps. Only the panned strip
/// may rebuild; its siblings keep replaying.
#[gpui_kit::test]
fn a_touchpad_pan_rebuilds_the_panned_strip_every_frame(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    settle_panels(cx);
    let node = view.update(cx, |shell, _| shell.mixer.presentation.order[0]);
    let center = view.update(cx, |shell, cx| {
        shell.mixer.presentation.faders[&node]
            .state
            .read(cx)
            .bounds()
            .center()
    });
    let pan = |cx: &mut VisualTestContext| {
        cx.simulate_event(ScrollWheelEvent {
            position: center,
            delta: ScrollDelta::Pixels(point(px(0.), px(-3.))),
            ..Default::default()
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
    };
    // The first event also moves the pointer onto the fader; count from the
    // frames after it.
    pan(cx);
    let before = view.read_with(cx, |shell, _| shell.trace.borrow().strip_renders);
    for _ in 0..5 {
        pan(cx);
    }
    let after = view.read_with(cx, |shell, _| shell.trace.borrow().strip_renders);
    assert_eq!(
        after - before,
        5,
        "each panned frame must rebuild exactly the panned strip"
    );
    finish_service(runtime);
}

/// Double click resets a fader wherever its second press lands. The first
/// press jumps the thumb to the pointer and the strip repaints it there
/// within a frame, so a human's second press hits the thumb, which claims
/// its presses for itself: a bubble-phase click never counted to two, and
/// the reset only worked beside the track.
#[gpui_kit::test]
fn double_click_resets_the_fader_after_the_first_click_moved_the_thumb(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    settle_panels(cx);
    let node = view.update(cx, |shell, _| shell.mixer.presentation.order[0]);
    // A press well below the unity thumb, on the bare track.
    let press = view.update(cx, |shell, cx| {
        let bounds = shell.mixer.presentation.faders[&node]
            .state
            .read(cx)
            .bounds();
        point(bounds.center().x, bounds.top() + bounds.size.height * 0.75)
    });
    let click = |cx: &mut VisualTestContext, click_count: usize| {
        cx.simulate_event(gpui_kit::MouseDownEvent {
            position: press,
            button: MouseButton::Left,
            click_count,
            ..Default::default()
        });
        cx.simulate_event(gpui_kit::MouseUpEvent {
            position: press,
            button: MouseButton::Left,
            click_count,
            ..Default::default()
        });
        // A real double click takes longer than a frame: the thumb is
        // already drawn under the pointer when the second press arrives.
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
    };
    click(cx, 1);
    poll(&view, cx);
    let jumped = view.read_with(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .node(node)
            .expect("strip node")
            .mixer
            .gain
    });
    assert!(
        jumped < 0.5,
        "the first click jumps to the press, got {jumped}"
    );
    click(cx, 2);
    poll(&view, cx);
    let (gain, thumb) = view.read_with(cx, |shell, cx| {
        (
            shell
                .state
                .read(cx)
                .snapshot
                .graph
                .node(node)
                .expect("strip node")
                .mixer
                .gain,
            shell.mixer.presentation.faders[&node]
                .state
                .read(cx)
                .value()
                .end(),
        )
    });
    assert!(
        (gain - 1.).abs() < 1e-6,
        "the second press restores unity, got {gain}"
    );
    assert!(
        (thumb - (1. - FaderScale::position(1.))).abs() < 1e-6,
        "the thumb returns to unity, got {thumb}"
    );
    finish_service(runtime);
}

/// The user's repro: select the strip by clicking its bottom header, then
/// drag the fader a tiny bit — the thumb must not lock onto -inf. The
/// selection rebuilds the strip and (when the inspector is open) rewires
/// the node's meter visibility and the inspector panel; none of that may
/// corrupt the shared slider state.
#[gpui_kit::test]
fn mixer_fader_small_drag_survives_strip_selection(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    crate::ui::shell::test_harness::settle_panels(cx);
    let node = view.update(cx, |shell, _| shell.mixer.presentation.order[0]);
    // Select the strip the way the header click does.
    view.update(cx, |shell, cx| {
        shell.selection.node = Some(node);
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let start_value = 1. - FaderScale::position(1.);
    let slider = view.read_with(cx, |shell, _| {
        shell.mixer.presentation.faders[&node].state.clone()
    });
    cx.update(|window, cx| {
        slider.update(cx, |slider, cx| slider.set_value(start_value, window, cx))
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let (thumb_x, thumb_y) = view.update(cx, |shell, cx| {
        let bounds = shell.mixer.presentation.faders[&node]
            .state
            .read(cx)
            .bounds();
        (
            bounds.center().x,
            bounds.top() + bounds.size.height * FaderScale::position(1.),
        )
    });
    let press = point(thumb_x, thumb_y);
    cx.simulate_mouse_down(press, MouseButton::Left, Modifiers::default());
    for step in 0..4 {
        cx.simulate_mouse_move(
            press + point(px(0.), px(2. * (step as f32) + 2.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
        });
    }
    cx.simulate_mouse_up(
        press + point(px(0.), px(10.)),
        MouseButton::Left,
        Modifiers::default(),
    );
    for _ in 0..3 {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
        });
        let held = view.read_with(cx, |shell, cx| {
            shell.mixer.presentation.faders[&node]
                .state
                .read(cx)
                .value()
                .end()
        });
        assert!(
            held > 0.5,
            "with the strip selected the thumb snapped to {held}"
        );
    }
    poll(&view, cx);
    let final_db = view.update(cx, |shell, cx| {
        let gain = shell
            .state
            .read(cx)
            .snapshot
            .graph
            .node(node)
            .unwrap()
            .mixer
            .gain;
        20. * gain.log10()
    });
    assert!(
        (-6. ..=0.01).contains(&final_db),
        "a ~10px drag from unity landed at {final_db} dB with the strip selected"
    );
    // And the same drag with the inspector open: the inspector shares the
    // slider state and rebuilds per publish.
    view.update(cx, |shell, cx| {
        shell.open_inspector();
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    crate::ui::shell::test_harness::settle_panels(cx);
    cx.update(|window, cx| {
        slider.update(cx, |slider, cx| slider.set_value(start_value, window, cx))
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let (thumb_x, thumb_y) = view.update(cx, |shell, cx| {
        let bounds = shell.mixer.presentation.faders[&node]
            .state
            .read(cx)
            .bounds();
        (
            bounds.center().x,
            bounds.top() + bounds.size.height * FaderScale::position(1.),
        )
    });
    let press = point(thumb_x, thumb_y);
    cx.simulate_mouse_down(press, MouseButton::Left, Modifiers::default());
    for step in 0..4 {
        cx.simulate_mouse_move(
            press + point(px(0.), px(2. * (step as f32) + 2.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
        });
    }
    cx.simulate_mouse_up(
        press + point(px(0.), px(10.)),
        MouseButton::Left,
        Modifiers::default(),
    );
    for _ in 0..3 {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let held = view.read_with(cx, |shell, cx| {
            shell.mixer.presentation.faders[&node]
                .state
                .read(cx)
                .value()
                .end()
        });
        assert!(
            held > 0.5,
            "with the inspector open the thumb snapped to {held}"
        );
    }
    poll(&view, cx);
    let final_db = view.update(cx, |shell, cx| {
        let gain = shell
            .state
            .read(cx)
            .snapshot
            .graph
            .node(node)
            .unwrap()
            .mixer
            .gain;
        20. * gain.log10()
    });
    assert!(
        (-6. ..=0.01).contains(&final_db),
        "a ~10px drag from unity landed at {final_db} dB with the inspector open"
    );
    finish_service(runtime);
}

/// Same small drag, but the window was resized after the strips laid out:
/// the strips must re-derive their pointer mapping from the new geometry
/// instead of mapping against the pre-resize track and clamping to the rail.
#[gpui_kit::test]
fn mixer_fader_small_drag_after_resize_tracks_the_new_geometry(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    crate::ui::shell::test_harness::settle_panels(cx);
    let node = view.update(cx, |shell, _| shell.mixer.presentation.order[0]);
    let start_value = 1. - FaderScale::position(1.);
    let slider = view.read_with(cx, |shell, _| {
        shell.mixer.presentation.faders[&node].state.clone()
    });
    cx.update(|window, cx| {
        slider.update(cx, |slider, cx| slider.set_value(start_value, window, cx))
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    // A real layout change the strip key does not mention: the window is
    // shortened, so every strip's height (and its fader track) changes.
    cx.simulate_resize(size(px(1440.), px(640.)));
    view.update(cx, |_, cx| cx.notify());
    cx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
    });
    let (thumb_x, thumb_y, _track_height) = view.update(cx, |shell, cx| {
        let bounds = shell.mixer.presentation.faders[&node]
            .state
            .read(cx)
            .bounds();
        (
            bounds.center().x,
            bounds.top() + bounds.size.height * FaderScale::position(1.),
            f32::from(bounds.size.height),
        )
    });
    let press = point(thumb_x, thumb_y);
    cx.simulate_mouse_down(press, MouseButton::Left, Modifiers::default());
    for step in 0..4 {
        cx.simulate_mouse_move(
            press + point(px(0.), px(2. * (step as f32) + 2.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
        });
    }
    cx.simulate_mouse_up(
        press + point(px(0.), px(10.)),
        MouseButton::Left,
        Modifiers::default(),
    );
    poll(&view, cx);
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let (final_value, final_db) = view.update(cx, |shell, cx| {
        let value = shell.mixer.presentation.faders[&node]
            .state
            .read(cx)
            .value()
            .end();
        let gain = shell
            .state
            .read(cx)
            .snapshot
            .graph
            .node(node)
            .unwrap()
            .mixer
            .gain;
        (value, 20. * gain.log10())
    });
    assert!(
        final_value > 0.5,
        "a small drag after a resize must not land on the rail (value {final_value}, {final_db} dB)"
    );
    assert!(
        (-6. ..=0.01).contains(&final_db),
        "a ~10px drag after a resize landed at {final_db} dB"
    );
    finish_service(runtime);
}

/// Undo must outrank an in-flight fader drag (audit SD-7): the drag holds the
/// snapshot write-back down, so an undo landing mid-drag used to stay
/// invisible (thumb pinned to the pointer) and the release then dispatched
/// the stale pointer value over the undone gain — undo seemed to work only
/// sometimes. The journal step now cancels the active drag: the write-back
/// reopens so the thumb follows the undone value, and the release drops the
/// gesture's stale tail instead of landing it as a fresh edit.
#[gpui_kit::test]
fn undo_during_a_fader_drag_lands_and_the_release_cannot_overwrite_it(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    crate::ui::shell::test_harness::settle_panels(cx);
    let node = view.update(cx, |shell, _| shell.mixer.presentation.order[0]);
    let gain_of = |view: &Entity<StudioShell>, cx: &mut VisualTestContext| -> f64 {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell
                .state
                .read(cx)
                .snapshot
                .graph
                .node(node)
                .expect("strip node")
                .mixer
                .gain
        })
    };
    // A journaled baseline edit gives the undo something to restore: 0.5
    // (-6 dB). The drag below will push the journal past it.
    view.update(cx, |shell, cx| {
        let mixer = shell
            .state
            .read(cx)
            .snapshot
            .graph
            .node(node)
            .expect("strip node")
            .mixer;
        shell.state.update(cx, |state, _| {
            state.dispatch(crate::service::AppRequest::EditGraph(
                crate::service::GraphEdit::SetMixer {
                    node,
                    state: crate::service::MixerState { gain: 0.5, ..mixer },
                },
            ));
        });
    });
    wait_until(Duration::from_secs(2), || {
        (gain_of(&view, cx) - 0.5).abs() < 1e-9
    });
    // Same-node mixer edits merge into one undo step inside the journal's
    // 500 ms coalesce window; the baseline must fall outside it so the undo
    // steps back to 0.5 rather than past it to unity.
    std::thread::sleep(Duration::from_millis(600));
    let undo_position = 1. - FaderScale::position(0.5);
    // Press below the -6 dB thumb and hold: the press revalues the slider and
    // its Change dispatches immediately, so the journal head is the press's
    // own value and the pointer owns the thumb (write-back suppressed).
    let press = view.update(cx, |shell, cx| {
        let bounds = shell.mixer.presentation.faders[&node]
            .state
            .read(cx)
            .bounds();
        point(
            bounds.center().x,
            bounds.top() + bounds.size.height * FaderScale::position(0.5) + px(8.),
        )
    });
    cx.simulate_mouse_down(press, MouseButton::Left, Modifiers::default());
    wait_until(Duration::from_secs(2), || gain_of(&view, cx) < 0.5);
    view.update(cx, |shell, cx| {
        assert!(
            shell.state.read(cx).snapshot.graph.can_undo,
            "the drag's dispatch must be journaled before the undo"
        );
        assert_ne!(
            shell.mixer.presentation.faders[&node]
                .state
                .read(cx)
                .value()
                .end(),
            undo_position,
            "the dragging thumb must sit at the pointer, not at the snapshot"
        );
    });
    // Undo mid-drag. The undo publishes the restored gain while the pointer
    // is still down; deliberately no frame renders in between, so the slider
    // state still carries the stale pointer value when the release lands.
    // The journal step is invoked directly: the mixer page keeps no element
    // under the shell's focus handle for ctrl-z to bubble through (the
    // keystroke routing itself is covered by the window-level undo tests).
    cx.update(|window, cx| {
        view.update(cx, |shell, cx| shell.undo_redo_graph(false, window, cx));
    });
    wait_until(Duration::from_secs(2), || {
        (gain_of(&view, cx) - 0.5).abs() < 1e-9
    });
    cx.simulate_mouse_up(press, MouseButton::Left, Modifiers::default());
    // The cancelled gesture's release must not re-land its stale value: drain
    // the mailbox and give any (wrongly) dispatched edit time to publish.
    for _ in 0..3 {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
        });
    }
    let (gain, thumb) = view.update(cx, |shell, cx| {
        (
            shell
                .state
                .read(cx)
                .snapshot
                .graph
                .node(node)
                .expect("strip node")
                .mixer
                .gain,
            shell.mixer.presentation.faders[&node]
                .state
                .read(cx)
                .value()
                .end(),
        )
    });
    assert!(
        (gain - 0.5).abs() < 1e-9,
        "the release must not overwrite the undone gain, got {gain}"
    );
    assert!(
        (thumb - undo_position).abs() < 1e-6,
        "the thumb must follow the undone value after the drag was cancelled, got {thumb}"
    );
    finish_service(runtime);
}

#[gpui_kit::test]
fn fader_readout_click_to_type_commits_valid_and_rejects_invalid(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1600.), px(1000.)));
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    let id = view.update(cx, |shell, _| shell.mixer.presentation.order[0]);
    let input = |view: &Entity<StudioShell>, cx: &mut VisualTestContext| {
        view.update(cx, |shell, _| {
            shell.mixer.presentation.value_inputs[&id].clone()
        })
    };
    let gain = |view: &Entity<StudioShell>, cx: &mut VisualTestContext| -> (f64, Option<NodeId>) {
        view.update(cx, |shell, cx| {
            let graph = &shell.state.read(cx).snapshot.graph;
            (
                graph.node(id).expect("strip node").mixer.gain,
                shell.mixer.presentation.editing_value,
            )
        })
    };
    let editor = input(&view, cx);

    let editing = open_editor(&view, cx, readout_of(id), |shell| {
        shell.mixer.presentation.editing_value
    });
    assert_eq!(editing, id);
    cx.update(|window, cx| window.render_frame(cx));
    cx.simulate_input("-6");
    cx.simulate_keystrokes("enter");
    poll(&view, cx);
    let (value, editing) = gain(&view, cx);
    assert!(
        (value - 10f64.powf(-6. / 20.)).abs() < 1e-9,
        "typed -6 dB must land, got {value}"
    );
    assert_eq!(editing, None, "a valid entry closes the editor");

    let (before, _) = gain(&view, cx);
    for rejected in ["abc", "99"] {
        open_editor(&view, cx, readout_of(id), |shell| {
            shell.mixer.presentation.editing_value
        });
        type_and_commit(&view, cx, &editor, rejected);
        let (value, editing) = gain(&view, cx);
        assert_eq!(value, before, "\"{rejected}\" must change nothing");
        assert_eq!(editing, None, "an invalid entry still closes the editor");
    }

    open_editor(&view, cx, readout_of(id), |shell| {
        shell.mixer.presentation.editing_value
    });
    type_and_commit(&view, cx, &editor, "-inf");
    let (value, _) = gain(&view, cx);
    assert_eq!(value, 0., "\"-inf\" is exact digital silence");
    open_editor(&view, cx, readout_of(id), |shell| {
        shell.mixer.presentation.editing_value
    });
    type_and_commit(&view, cx, &editor, "−∞");
    let (value, editing) = gain(&view, cx);
    assert_eq!(value, 0., "the Unicode ∞ spelling is silence too");
    assert_eq!(editing, None);
    finish_service(runtime);
}

#[gpui_kit::test]
fn fader_readout_blur_commits_valid_and_rejects_invalid(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1600.), px(1000.)));
    activate_window(cx);
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    let id = view.update(cx, |shell, _| shell.mixer.presentation.order[0]);
    let editor = view.update(cx, |shell, _| {
        shell.mixer.presentation.value_inputs[&id].clone()
    });
    let gain = |view: &Entity<StudioShell>, cx: &mut VisualTestContext| -> (f64, Option<NodeId>) {
        view.update(cx, |shell, cx| {
            let graph = &shell.state.read(cx).snapshot.graph;
            (
                graph.node(id).expect("strip node").mixer.gain,
                shell.mixer.presentation.editing_value,
            )
        })
    };

    // Focus loss runs the same commit path as Enter.
    let editing = open_editor(&view, cx, readout_of(id), |shell| {
        shell.mixer.presentation.editing_value
    });
    assert_eq!(editing, id);
    type_and_blur(&view, cx, &editor, "-6");
    let (value, editing) = gain(&view, cx);
    assert!(
        (value - 10f64.powf(-6. / 20.)).abs() < 1e-9,
        "blur must commit -6 dB, got {value}"
    );
    assert_eq!(editing, None, "blur closes the editor");

    // An invalid entry changes nothing on blur, and still closes.
    let (before, _) = gain(&view, cx);
    for rejected in ["abc", "99"] {
        open_editor(&view, cx, readout_of(id), |shell| {
            shell.mixer.presentation.editing_value
        });
        type_and_blur(&view, cx, &editor, rejected);
        let (value, editing) = gain(&view, cx);
        assert_eq!(
            value, before,
            "blur with \"{rejected}\" must change nothing"
        );
        assert_eq!(editing, None, "an invalid blur still closes the editor");
    }
    finish_service(runtime);
}

#[gpui_kit::test]
fn fader_readout_enter_then_stale_blur_commits_once(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1600.), px(1000.)));
    activate_window(cx);
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    let id = view.update(cx, |shell, _| shell.mixer.presentation.order[0]);
    let editor = view.update(cx, |shell, _| {
        shell.mixer.presentation.value_inputs[&id].clone()
    });
    let gain = |view: &Entity<StudioShell>, cx: &mut VisualTestContext| -> (f64, Option<NodeId>) {
        view.update(cx, |shell, cx| {
            let graph = &shell.state.read(cx).snapshot.graph;
            (
                graph.node(id).expect("strip node").mixer.gain,
                shell.mixer.presentation.editing_value,
            )
        })
    };

    open_editor(&view, cx, readout_of(id), |shell| {
        shell.mixer.presentation.editing_value
    });
    type_and_commit(&view, cx, &editor, "-6");
    let (value, editing) = gain(&view, cx);
    assert!((value - 10f64.powf(-6. / 20.)).abs() < 1e-9);
    assert_eq!(editing, None);

    // Enter closed the editor; a late blur carrying new text must find no
    // active editor and dispatch nothing.
    cx.update(|window, cx| {
        editor.update(cx, |input, cx| {
            input.set_value("+6", window, cx);
            cx.emit(gpui_kit::component::input::InputEvent::Blur);
        });
    });
    poll(&view, cx);
    let (value, editing) = gain(&view, cx);
    assert!(
        (value - 10f64.powf(-6. / 20.)).abs() < 1e-9,
        "a stale blur after Enter must not re-dispatch, got {value}"
    );
    assert_eq!(editing, None);
    finish_service(runtime);
}

/// Clicking anywhere outside the open editor commits it like Enter. The
/// engine statusbar carries no focusable surface, so the input never loses
/// focus and this exercises the window root's outside-click path, not the
/// blur path.
#[gpui_kit::test]
fn fader_readout_commits_when_clicking_outside_the_editor(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1600.), px(1000.)));
    activate_window(cx);
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    let id = view.update(cx, |shell, _| shell.mixer.presentation.order[0]);
    let editor = view.update(cx, |shell, _| {
        shell.mixer.presentation.value_inputs[&id].clone()
    });
    let gain = |view: &Entity<StudioShell>, cx: &mut VisualTestContext| -> (f64, Option<NodeId>) {
        view.update(cx, |shell, cx| {
            let graph = &shell.state.read(cx).snapshot.graph;
            (
                graph.node(id).expect("strip node").mixer.gain,
                shell.mixer.presentation.editing_value,
            )
        })
    };
    let outside = cx.update(|window, _| window.find("engine-statusbar").bounds().center());
    let click = |view: &Entity<StudioShell>,
                 cx: &mut VisualTestContext,
                 position: gpui_kit::Point<gpui_kit::Pixels>| {
        cx.simulate_event(gpui_kit::MouseDownEvent {
            position,
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        });
        cx.simulate_event(gpui_kit::MouseUpEvent {
            position,
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
            click_count: 1,
        });
        poll(view, cx);
    };

    open_editor(&view, cx, readout_of(id), |shell| {
        shell.mixer.presentation.editing_value
    });
    cx.update(|window, cx| {
        editor.update(cx, |input, cx| input.set_value("-6", window, cx));
        window.render_frame(cx);
    });
    click(&view, cx, outside);
    let (value, editing) = gain(&view, cx);
    assert!(
        (value - 10f64.powf(-6. / 20.)).abs() < 1e-9,
        "an outside click must commit -6 dB, got {value}"
    );
    assert_eq!(editing, None, "an outside click closes the editor");

    // Invalid text: the outside click still closes, and changes nothing.
    let (before, _) = gain(&view, cx);
    open_editor(&view, cx, readout_of(id), |shell| {
        shell.mixer.presentation.editing_value
    });
    cx.update(|window, cx| {
        editor.update(cx, |input, cx| input.set_value("abc", window, cx));
        window.render_frame(cx);
    });
    click(&view, cx, outside);
    let (value, editing) = gain(&view, cx);
    assert_eq!(
        value, before,
        "an outside click with invalid text changes nothing"
    );
    assert_eq!(
        editing, None,
        "an invalid outside click still closes the editor"
    );
    finish_service(runtime);
}

#[gpui_kit::test]
fn fader_readout_editor_occupies_the_label_box(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1600.), px(1000.)));
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    let id = view.update(cx, |shell, _| shell.mixer.presentation.order[0]);
    let label = cx.update(|window, _| window.find(readout_of(id)).bounds());

    open_editor(&view, cx, readout_of(id), |shell| {
        shell.mixer.presentation.editing_value
    });
    let input = view.update(cx, |shell, _| {
        shell.mixer.presentation.value_inputs[&id].clone()
    });
    let editor =
        cx.update(|window, _| window.find(("editable-editor", input.entity_id())).bounds());
    assert!(
        (f32::from(editor.top()) - f32::from(label.top())).abs() <= 1.,
        "the editor text must start where the readout started"
    );
    // One text line in the readout's 12px font is round(phi * 12) = 19px;
    // the old editor forced a 32px input box.
    assert_eq!(
        editor.size.height,
        px(19.),
        "the editor is one text line tall"
    );
    assert!(
        (f32::from(editor.left()) - f32::from(label.left())).abs() <= 1.
            && (f32::from(editor.right()) - f32::from(label.right())).abs() <= 1.,
        "the underline field spans the readout's width"
    );
    finish_service(runtime);
}

#[gpui_kit::test]
fn mixer_and_inspector_mount_only_the_clicked_fader_editor(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1600.), px(1000.)));
    activate_window(cx);
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = true;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    let (id, input) = view.update(cx, |shell, cx| {
        let id = shell.mixer.presentation.order[0];
        shell.selection.node = Some(id);
        shell.selection.route = None;
        cx.notify();
        (id, shell.mixer.presentation.value_inputs[&id].clone())
    });
    crate::ui::shell::test_harness::settle_panels(cx);
    for label in [readout_of(id), format!("inspector-fader-{id:?}").into()] {
        cx.update(|window, cx| {
            window.render_frame(cx);
            let bounds = window.find(label.clone()).bounds();
            window.click(label, cx);
            window.render_frame(cx);
            let editor = window.find(("editable-editor", input.entity_id())).bounds();
            assert!(bounds.contains(&editor.center()));
        });
        type_and_commit(&view, cx, &input, "-6");
    }
    finish_service(runtime);
}

#[gpui_kit::test]
fn node_gain_and_pan_readouts_commit_their_own_parameters(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    let gain_id = view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph;
        graph
            .nodes
            .iter()
            .find(|node| {
                graph
                    .graph
                    .get_node(node.id)
                    .is_ok_and(|logical| logical.kind() == NodeKind::Gain)
            })
            .unwrap()
            .id
    });

    // The Gain node's strip fader edits mixer.gain; its "Requested" field is
    // a separate family editing the node's own DSP gain.
    let input = view.update(cx, |shell, _| {
        shell.mixer.presentation.node_gain_inputs[&gain_id].clone()
    });
    view.update(cx, |shell, _| {
        shell.mixer.presentation.editing_node_gain = Some(gain_id)
    });
    type_and_commit(&view, cx, &input, "+6");
    view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph;
        assert!(
            (graph.node(gain_id).unwrap().gain - 10f64.powf(6. / 20.)).abs() < 1e-9,
            "\"+6\" set the node gain, got {}",
            graph.node(gain_id).unwrap().gain
        );
        assert_eq!(graph.node(gain_id).unwrap().mixer.gain, 1.);
        assert!(shell.mixer.presentation.editing_node_gain.is_none());
    });

    view.update(cx, |shell, _| {
        shell.mixer.presentation.editing_node_gain = Some(gain_id)
    });
    type_and_commit(&view, cx, &input, "99");
    view.update(cx, |shell, cx| {
        let gain = shell
            .state
            .read(cx)
            .snapshot
            .graph
            .node(gain_id)
            .unwrap()
            .gain;
        assert!(
            (gain - 10f64.powf(6. / 20.)).abs() < 1e-9,
            "\"99\" is out of range and changes nothing"
        );
    });

    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(crate::service::AppRequest::EditGraph(
                crate::service::GraphEdit::AddNode {
                    kind: NodeKind::Pan,
                    channels: 2,
                },
            ));
        });
    });
    poll(&view, cx);
    let (pan_id, input) = view.update(cx, |shell, _| {
        let id = shell
            .mixer
            .presentation
            .node_pan_inputs
            .keys()
            .copied()
            .last()
            .expect("the pan node has a position editor");
        (id, shell.mixer.presentation.node_pan_inputs[&id].clone())
    });
    assert!(
        !view.update(cx, |shell, _| shell
            .mixer
            .presentation
            .editing_value
            .is_some()),
        "the pan node's strip fader family stays independent"
    );
    view.update(cx, |shell, _| {
        shell.mixer.presentation.editing_node_pan = Some(pan_id)
    });
    type_and_commit(&view, cx, &input, "R25");
    view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph;
        assert!(
            (graph.node(pan_id).unwrap().pan - 0.25).abs() < 1e-9,
            "\"R25\" set the pan position, got {}",
            graph.node(pan_id).unwrap().pan
        );
        assert_eq!(graph.node(pan_id).unwrap().mixer.balance, 0.);
        assert!(shell.mixer.presentation.editing_node_pan.is_none());
    });
    finish_service(runtime);
}

/// One wheel notch is the same 1 dB on a strip fader and on a send bar: both
/// slots carry `editors::fader_step`, and this drives the real gesture
/// surface of each — the fader's track and the send bar — through the same
/// `Lines { y: 1. }` notch the kit classifies as one detent. Each control is
/// driven on its own axis, because a send bar is laid out horizontally: the
/// fader takes a vertical notch, the bar a horizontal one, and both must
/// still move their gain by the same decibel amount.
#[gpui_kit::test]
fn one_wheel_notch_moves_a_strip_fader_and_a_send_by_the_same_one_db(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    show_mixer(&view, cx);
    let node = view.update(cx, |shell, _| shell.mixer.presentation.order[0]);
    let edge = view.update(cx, |shell, cx| {
        shell.state.read(cx).snapshot.graph.graph.edges()[0].id()
    });
    // Both slots start from unity, so one notch up runs the slot's own step
    // once: the two resulting gains must be the same number.
    view.update(cx, |shell, cx| {
        let mixer = shell
            .state
            .read(cx)
            .snapshot
            .graph
            .node(node)
            .expect("strip node")
            .mixer;
        shell.state.update(cx, |state, _| {
            state.dispatch(crate::service::AppRequest::EditGraph(
                crate::service::GraphEdit::SetMixer {
                    node,
                    state: crate::service::MixerState { gain: 1., ..mixer },
                },
            ));
        });
    });
    poll(&view, cx);
    let fader_center = view.update(cx, |shell, cx| {
        shell.mixer.presentation.faders[&node]
            .state
            .read(cx)
            .bounds()
            .center()
    });
    let send_center = cx.update(|window, _| {
        window
            .find(SharedString::from(format!("send-track-{edge:?}")))
            .bounds()
            .center()
    });
    let notch = |cx: &mut VisualTestContext, position, delta| {
        cx.simulate_event(ScrollWheelEvent {
            position,
            delta,
            ..Default::default()
        });
        cx.update(|window, cx| window.render_frame(cx));
    };
    // The fader is vertical: wheel up. The send bar is horizontal: wheel
    // right. Both are one whole-line notch, one step in gain.
    notch(cx, fader_center, ScrollDelta::Lines(point(0., 1.)));
    poll(&view, cx);
    let fader_gain = view.update(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .node(node)
            .expect("strip node")
            .mixer
            .gain
    });
    notch(cx, send_center, ScrollDelta::Lines(point(1., 0.)));
    poll(&view, cx);
    let send_gain_now = view.update(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .graph
            .get_edge(edge)
            .expect("send edge")
            .params()
            .gain
    });
    let db = |gain: f64| 20. * gain.log10();
    assert!(
        (db(fader_gain) - 1.).abs() < 0.01,
        "one notch on the strip fader from unity is +1 dB, got {} dB",
        db(fader_gain)
    );
    assert!(
        (db(send_gain_now) - db(fader_gain)).abs() < 1e-6,
        "the same notch moved the send {} dB and the strip fader {} dB",
        db(send_gain_now),
        db(fader_gain)
    );
    finish_service(runtime);
}
