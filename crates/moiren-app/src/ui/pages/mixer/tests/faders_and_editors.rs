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
fn balance_drag_targets_its_own_strip_and_double_click_centers_it(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    let id = view.update(cx, |shell, _| shell.mixer.presentation.order[0]);
    let bounds = cx.update(|window, _| {
        window
            .find(SharedString::from(format!("balance-track-{id:?}")))
            .bounds()
    });
    let target = point(bounds.left() + bounds.size.width * 0.75, bounds.center().y);
    cx.simulate_mouse_down(bounds.center(), MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(
        bounds.center() + point(px(12.), px(0.)),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    cx.update(|window, cx| window.render_frame(cx));
    cx.simulate_mouse_move(target, Some(MouseButton::Left), Modifiers::default());
    cx.simulate_mouse_up(target, MouseButton::Left, Modifiers::default());
    poll(&view, cx);
    view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph;
        assert!(
            (graph.node(id).unwrap().mixer.balance - 0.5).abs() < 0.02,
            "dragging the first strip must use that strip's balance bounds"
        );
        assert!(
            graph
                .nodes
                .iter()
                .filter(|node| node.id != id)
                .all(|node| node.mixer.balance == 0.),
            "other strips must keep their balance"
        );
        assert_eq!(graph.active_revision, None);
    });
    cx.simulate_event(gpui_kit::MouseDownEvent {
        position: target,
        button: MouseButton::Left,
        modifiers: Modifiers::default(),
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_event(gpui_kit::MouseUpEvent {
        position: target,
        button: MouseButton::Left,
        modifiers: Modifiers::default(),
        click_count: 2,
    });
    poll(&view, cx);
    view.update(cx, |shell, cx| {
        assert_eq!(
            shell
                .state
                .read(cx)
                .snapshot
                .graph
                .node(id)
                .unwrap()
                .mixer
                .balance,
            0.
        );
    });
    finish_service(runtime);
}

/// A horizontal wheel notch is `Lines { x: 1. }` (a tilt wheel, a horizontal
/// touchpad fling): the balance strip is laid out horizontally, so `lines.x`
/// steps it by the one shared stereo step — positive x moves right
/// (+0.025, matching the inspector's Left/Right buttons' sign convention) —
/// and a *vertical* notch does nothing at all. Wheel steps ride the same
/// dispatch as the drag edits, clamp to the ±1 track limits, and stop
/// propagating only when they really consume the event (the old code stopped
/// first, then dropped vertical scroll, so the strip swallowed the wheel
/// without acting on it).
#[gpui_kit::test]
fn balance_wheel_steps_the_shared_stereo_step_and_clamps_at_the_limits(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    let id = view.update(cx, |shell, _| shell.mixer.presentation.order[0]);
    let set_balance = |view: &Entity<StudioShell>, cx: &mut VisualTestContext, balance: f64| {
        view.update(cx, |shell, cx| {
            let mixer = shell
                .state
                .read(cx)
                .snapshot
                .graph
                .node(id)
                .expect("strip node")
                .mixer;
            shell.state.update(cx, |state, _| {
                state.dispatch(crate::service::AppRequest::EditGraph(
                    crate::service::GraphEdit::SetMixer {
                        node: id,
                        state: crate::service::MixerState { balance, ..mixer },
                    },
                ));
            });
        });
        poll(view, cx);
    };
    let balance = |view: &Entity<StudioShell>, cx: &mut VisualTestContext| -> f64 {
        view.update(cx, |shell, cx| {
            shell
                .state
                .read(cx)
                .snapshot
                .graph
                .node(id)
                .expect("strip node")
                .mixer
                .balance
        })
    };
    // A whole-line notch on the strip's own axis, with optional modifiers.
    let notch = |view: &Entity<StudioShell>,
                 cx: &mut VisualTestContext,
                 delta: ScrollDelta,
                 modifiers: Modifiers| {
        let center = cx.update(|window, _| {
            window
                .find(SharedString::from(format!("balance-track-{id:?}")))
                .bounds()
                .center()
        });
        cx.simulate_event(ScrollWheelEvent {
            position: center,
            delta,
            modifiers,
            ..Default::default()
        });
        poll(view, cx);
    };
    let right = |view: &Entity<StudioShell>, cx: &mut VisualTestContext| {
        notch(
            view,
            cx,
            ScrollDelta::Lines(point(3., 0.)),
            Modifiers::default(),
        );
    };
    let left = |view: &Entity<StudioShell>, cx: &mut VisualTestContext| {
        notch(
            view,
            cx,
            ScrollDelta::Lines(point(-3., 0.)),
            Modifiers::default(),
        );
    };

    assert_eq!(balance(&view, cx), 0.);
    // A vertical notch crosses the strip without touching it: a plain wheel
    // is not this control's travel, and it must stay free for the page.
    for y in [3., -3., 1.] {
        notch(
            &view,
            cx,
            ScrollDelta::Lines(point(0., y)),
            Modifiers::default(),
        );
        assert_eq!(
            balance(&view, cx),
            0.,
            "a vertical wheel notch (y={y}) must not move a horizontal balance strip"
        );
    }
    // Horizontal scroll right moves the balance right by one shared notch.
    right(&view, cx);
    assert!((balance(&view, cx) - PAN_STEP).abs() < PAN_STEP * 0.001);
    // Scrolling left moves it back left, past center, by the same step.
    left(&view, cx);
    left(&view, cx);
    assert!((balance(&view, cx) + PAN_STEP).abs() < PAN_STEP * 0.001);
    // Shift+wheel is the system's horizontal-scroll gesture, never a value
    // change — on either axis, whichever component carries the travel.
    for delta in [
        ScrollDelta::Lines(point(3., 0.)),
        ScrollDelta::Lines(point(0., 3.)),
        ScrollDelta::Pixels(point(px(30.), px(0.))),
    ] {
        notch(&view, cx, delta, Modifiers::shift());
        assert!(
            (balance(&view, cx) + PAN_STEP).abs() < PAN_STEP * 0.001,
            "{delta:?} under Shift must not move the balance"
        );
    }

    // Stepping clamps at the right limit instead of overshooting it: 0.95 is
    // two notches short of the rail at the shared step, so the second one
    // lands the rail and the third stays there.
    set_balance(&view, cx, 0.95);
    right(&view, cx);
    assert!((balance(&view, cx) - 0.975).abs() < PAN_STEP * 0.001);
    right(&view, cx);
    assert_eq!(balance(&view, cx), 1.);
    right(&view, cx);
    assert_eq!(balance(&view, cx), 1.);
    set_balance(&view, cx, -0.95);
    left(&view, cx);
    assert!((balance(&view, cx) + 0.975).abs() < PAN_STEP * 0.001);
    left(&view, cx);
    assert_eq!(balance(&view, cx), -1.);
    // The shared step makes the full span a whole number of notches:
    // 40 notches from the left rail land at center (the rail is -1, so the
    // sum is a 1e-16 f64 tail away from exact zero) and 40 more at the right
    // rail, so stepping never stalls short of a limit.
    set_balance(&view, cx, -1.);
    for _ in 0..40 {
        right(&view, cx);
    }
    assert!(balance(&view, cx).abs() < PAN_STEP * 0.001);
    for _ in 0..40 {
        right(&view, cx);
    }
    assert_eq!(balance(&view, cx), 1.);
    finish_service(runtime);
}

/// The strip fader is a vertical control: horizontal wheel travel — a tilt
/// wheel, a Shift+wheel, a horizontal touchpad pan — must leave the gain
/// alone, whatever the delta unit, while the same events over the horizontal
/// balance strip do move it. This is the shape rule at the shell level: a
/// control's axis comes from how it is laid out, not from what it writes.
#[gpui_kit::test]
fn wheel_axes_follow_the_control_shape_on_a_strip(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    let id = view.update(cx, |shell, _| shell.mixer.presentation.order[0]);
    let gain = |view: &Entity<StudioShell>, cx: &mut VisualTestContext| -> f64 {
        view.update(cx, |shell, cx| {
            shell
                .state
                .read(cx)
                .snapshot
                .graph
                .node(id)
                .expect("strip node")
                .mixer
                .gain
        })
    };
    let balance = |view: &Entity<StudioShell>, cx: &mut VisualTestContext| -> f64 {
        view.update(cx, |shell, cx| {
            shell
                .state
                .read(cx)
                .snapshot
                .graph
                .node(id)
                .expect("strip node")
                .mixer
                .balance
        })
    };
    let before = gain(&view, cx);
    // Strips (each with a fader) and send bars both carry a slider track, so
    // the lookup is scoped to this strip's levels area, which holds exactly
    // one slider: the fader.
    let levels = SharedString::from(format!("strip-levels-{id:?}"));
    let fader_center = cx.update(|window, _| {
        window
            .within(levels.clone())
            .find("slider-bar-container")
            .bounds()
            .center()
    });
    // The gesture surface sits above the slider, so the pointer must be
    // hovering the track for the wheel to reach it.
    cx.simulate_mouse_move(fader_center, None, Modifiers::default());

    // Horizontal travel in either unit: no gain change.
    for delta in [
        ScrollDelta::Lines(point(3., 0.)),
        ScrollDelta::Lines(point(-3., 0.)),
        ScrollDelta::Pixels(point(px(40.), px(0.))),
    ] {
        cx.simulate_event(ScrollWheelEvent {
            position: fader_center,
            delta,
            modifiers: Modifiers::default(),
            ..Default::default()
        });
        poll(&view, cx);
        assert!(
            (gain(&view, cx) - before).abs() < 1e-12,
            "{delta:?} lies across the vertical fader and must not move the gain"
        );
    }
    // Shift+wheel never adjusts audio, whatever its axis components.
    for delta in [
        ScrollDelta::Lines(point(3., 0.)),
        ScrollDelta::Lines(point(0., 3.)),
        ScrollDelta::Pixels(point(px(0.), px(-40.))),
    ] {
        cx.simulate_event(ScrollWheelEvent {
            position: fader_center,
            delta,
            modifiers: Modifiers::shift(),
            ..Default::default()
        });
        poll(&view, cx);
        assert!(
            (gain(&view, cx) - before).abs() < 1e-12,
            "{delta:?} under Shift must not move the gain"
        );
    }
    // A plain vertical notch still steps the gain: up is one notch louder.
    cx.simulate_event(ScrollWheelEvent {
        position: fader_center,
        delta: ScrollDelta::Lines(point(0., 3.)),
        modifiers: Modifiers::default(),
        ..Default::default()
    });
    poll(&view, cx);
    assert!(
        gain(&view, cx) > before,
        "a vertical notch over the fader must still raise the gain"
    );

    // The balance strip is horizontal: vertical travel leaves it alone.
    let balance_track = SharedString::from(format!("balance-track-{id:?}"));
    let balance_center =
        cx.update(|window, _| window.find(balance_track.clone()).bounds().center());
    cx.simulate_event(ScrollWheelEvent {
        position: balance_center,
        delta: ScrollDelta::Lines(point(0., 3.)),
        modifiers: Modifiers::default(),
        ..Default::default()
    });
    poll(&view, cx);
    assert_eq!(
        balance(&view, cx),
        0.,
        "a vertical notch must not move the horizontal balance strip"
    );
    finish_service(runtime);
}

#[gpui_kit::test]
fn send_numeric_edit_and_deleted_edge_cleanup_preserve_shared_layout(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    let edge = view.update(cx, |shell, cx| {
        shell.state.read(cx).snapshot.graph.graph.edges()[0].id()
    });
    let position = cx.update(|window, _| {
        window
            .find(SharedString::from(format!("send-value-{edge:?}")))
            .bounds()
            .center()
    });
    cx.simulate_event(gpui_kit::MouseDownEvent {
        position,
        button: MouseButton::Left,
        modifiers: Modifiers::default(),
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_event(gpui_kit::MouseUpEvent {
        position,
        button: MouseButton::Left,
        modifiers: Modifiers::default(),
        click_count: 2,
    });
    cx.update(|window, cx| {
        view.update(cx, |shell, cx| {
            assert_eq!(shell.mixer.presentation.editing_send, Some(edge));
            shell.mixer.presentation.send_inputs[&edge].update(cx, |input, cx| {
                input.set_value("-18.5", window, cx);
                cx.emit(gpui_kit::component::input::InputEvent::PressEnter {
                    secondary: false,
                    shift: false,
                });
            });
        });
    });
    poll(&view, cx);
    let order = view.update(cx, |shell, cx| {
        let gain = shell
            .state
            .read(cx)
            .snapshot
            .graph
            .graph
            .get_edge(edge)
            .unwrap()
            .params()
            .gain;
        assert!((20. * gain.log10() + 18.5).abs() < 0.00001);
        assert!(shell.mixer.presentation.editing_send.is_none());
        shell.mixer.presentation.order.clone()
    });
    // One Sends head folds the list on every strip (the collapse is global,
    // which is what keeps the meters aligned).
    let toggle = cx.update(|window, _| {
        window
            .find(SharedString::from(format!("sends-head-{:?}", order[0])))
            .bounds()
            .center()
    });
    cx.simulate_click(toggle, Modifiers::default());
    cx.update(|window, cx| {
        window.render_frame(cx);
        for id in &order {
            assert_eq!(
                window
                    .find(SharedString::from(format!("io-{id:?}")))
                    .bounds()
                    .size
                    .height,
                px(IO_COLLAPSED_H)
            );
        }
    });
    view.update(cx, |shell, cx| {
        shell.mixer.presentation.editing_send = Some(edge);
        shell.state.update(cx, |state, _| {
            state.dispatch(crate::service::AppRequest::EditGraph(
                crate::service::GraphEdit::Disconnect(edge),
            ));
        });
    });
    poll(&view, cx);
    view.update(cx, |shell, _| {
        assert!(shell.mixer.presentation.editing_send.is_none());
        assert!(!shell.mixer.presentation.send_inputs.contains_key(&edge));
        assert!(!shell.mixer.presentation.sends.contains_key(&edge));
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn send_numeric_edit_commits_on_blur_and_rejects_invalid(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    activate_window(cx);
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    let edge = view.update(cx, |shell, cx| {
        shell.state.read(cx).snapshot.graph.graph.edges()[0].id()
    });
    let gain = |view: &Entity<StudioShell>, cx: &mut VisualTestContext| {
        view.update(cx, |shell, cx| {
            let gain = shell
                .state
                .read(cx)
                .snapshot
                .graph
                .graph
                .get_edge(edge)
                .unwrap()
                .params()
                .gain;
            (gain, shell.mixer.presentation.editing_send)
        })
    };
    let open = |view: &Entity<StudioShell>, cx: &mut VisualTestContext| {
        let position = cx.update(|window, _| {
            window
                .find(SharedString::from(format!("send-value-{edge:?}")))
                .bounds()
                .center()
        });
        cx.simulate_event(gpui_kit::MouseDownEvent {
            position,
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
            click_count: 2,
            first_mouse: false,
        });
        cx.simulate_event(gpui_kit::MouseUpEvent {
            position,
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
            click_count: 2,
        });
        view.update(cx, |shell, _| {
            assert_eq!(
                shell.mixer.presentation.editing_send,
                Some(edge),
                "editor must open"
            );
        });
    };
    let editor = view.update(cx, |shell, _| {
        shell.mixer.presentation.send_inputs[&edge].clone()
    });

    // Focus loss runs the same commit path as Enter.
    open(&view, cx);
    type_and_blur(&view, cx, &editor, "-18.5");
    let (value, editing) = gain(&view, cx);
    assert!(
        (20. * value.log10() + 18.5).abs() < 1e-9,
        "blur must commit -18.5 dB"
    );
    assert_eq!(editing, None, "blur closes the send editor");

    // An invalid entry changes nothing on blur, and the editor stays open
    // on the user's text: refused, with the accepted range as its hint.
    open(&view, cx);
    type_and_blur(&view, cx, &editor, "abc");
    let (value, editing) = gain(&view, cx);
    assert!(
        (20. * value.log10() + 18.5).abs() < 1e-9,
        "an invalid blur changes nothing"
    );
    assert_eq!(editing, Some(edge), "an invalid blur keeps the editor open");
    view.update(cx, |shell, cx| {
        assert_eq!(
            editor.read(cx).value().as_ref(),
            "abc",
            "the refused text is kept, not silently discarded"
        );
        let hint = shell
            .mixer
            .presentation
            .refused_entry
            .as_deref()
            .expect("a refused entry carries its range hint");
        assert!(
            hint.contains("120") && hint.contains("24") && hint.contains("-inf"),
            "the send gain hint names the dB domain and silence: {hint}"
        );
    });
    // Typing a valid value into the still-open refused editor commits it.
    type_and_commit(&view, cx, &editor, "-24");
    let (value, editing) = gain(&view, cx);
    assert!(
        (20. * value.log10() + 24.).abs() < 1e-9,
        "the refused editor must still accept a valid value, got {value}"
    );
    assert_eq!(editing, None, "a valid entry closes the send editor");
    assert!(!view.update(cx, |shell, _| {
        shell.mixer.presentation.refused_entry.is_some()
    }));
    finish_service(runtime);
}

#[gpui_kit::test]
fn send_editor_accepts_the_shared_silence_spellings(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    activate_window(cx);
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    let edge = view.update(cx, |shell, cx| {
        shell.state.read(cx).snapshot.graph.graph.edges()[0].id()
    });
    let editor = view.update(cx, |shell, _| {
        shell.mixer.presentation.send_inputs[&edge].clone()
    });
    let gain = |view: &Entity<StudioShell>, cx: &mut VisualTestContext| {
        view.update(cx, |shell, cx| {
            shell
                .state
                .read(cx)
                .snapshot
                .graph
                .graph
                .get_edge(edge)
                .unwrap()
                .params()
                .gain
        })
    };
    let open = |view: &Entity<StudioShell>, cx: &mut VisualTestContext| {
        let position = cx.update(|window, _| {
            window
                .find(SharedString::from(format!("send-value-{edge:?}")))
                .bounds()
                .center()
        });
        cx.simulate_event(gpui_kit::MouseDownEvent {
            position,
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
            click_count: 2,
            first_mouse: false,
        });
        cx.simulate_event(gpui_kit::MouseUpEvent {
            position,
            button: MouseButton::Left,
            modifiers: Modifiers::default(),
            click_count: 2,
        });
        view.update(cx, |shell, _| {
            assert_eq!(
                shell.mixer.presentation.editing_send,
                Some(edge),
                "editor must open"
            );
        });
    };

    // The readout's U+2212 −∞ spelling must round-trip: the editor shows
    // "-inf", but the styled strip label renders the Unicode minus.
    open(&view, cx);
    type_and_blur(&view, cx, &editor, "−inf");
    assert_eq!(gain(&view, cx), 0., "−inf (U+2212) must parse as silence");
    // The case-insensitive long form the fader editor already accepts.
    open(&view, cx);
    type_and_blur(&view, cx, &editor, "-INFINITY");
    assert_eq!(gain(&view, cx), 0., "-INFINITY must parse as silence");
    finish_service(runtime);
}

/// Clicks one editable readout and asserts its editor opened.
fn open_editor(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    element: SharedString,
    editing: impl Fn(&StudioShell) -> Option<NodeId>,
) -> NodeId {
    cx.update(|window, cx| window.click(element, cx));
    view.update(cx, |shell, _| editing(shell).expect("editor must open"))
}

/// Types into an open editor and presses Enter; Enter runs the family's
/// subscription synchronously, then the shell re-renders past the dispatch.
fn type_and_commit(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    input: &Entity<gpui_kit::component::input::InputState>,
    text: &str,
) {
    cx.update(|window, cx| {
        input.update(cx, |input, cx| {
            input.set_value(text, window, cx);
            cx.emit(gpui_kit::component::input::InputEvent::PressEnter {
                secondary: false,
                shift: false,
            });
        });
    });
    poll(view, cx);
}

/// Makes the window active so real focus changes dispatch `Focus`/`Blur`
/// events: headless windows start inactive, and gpui blanks the focus paths
/// of the focus event for inactive windows, so `window.blur()` alone would
/// reach no listener.
fn activate_window(cx: &mut VisualTestContext) {
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
}

/// Types into an open editor and blurs it for real: the frame render turns
/// the focus loss into the input's `Blur` event, which runs the family's
/// commit subscription exactly like Enter does. One frame is drawn while the
/// editor holds focus first — gpui dispatches focus events on focus-path
/// changes between rendered frames, so the editor must appear focused in a
/// rendered frame before the loss can be observed.
fn type_and_blur(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    input: &Entity<gpui_kit::component::input::InputState>,
    text: &str,
) {
    cx.update(|window, cx| {
        input.update(cx, |input, cx| input.set_value(text, window, cx));
        window.render_frame(cx);
        window.blur(cx);
        window.render_frame(cx);
    });
    poll(view, cx);
}

fn readout_of(id: NodeId) -> SharedString {
    SharedString::from(format!("strip-readout-{id:?}"))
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
    open_editor(&view, cx, readout_of(id), |shell| {
        shell.mixer.presentation.editing_value
    });
    for rejected in ["abc", "99"] {
        type_and_commit(&view, cx, &editor, rejected);
        let (value, editing) = gain(&view, cx);
        assert_eq!(value, before, "\"{rejected}\" must change nothing");
        assert_eq!(
            editing,
            Some(id),
            "an invalid entry keeps the editor open instead of silently closing"
        );
        view.update(cx, |shell, cx| {
            assert_eq!(
                editor.read(cx).value().as_ref(),
                rejected,
                "the refused text stays in the editor"
            );
            assert!(
                shell.mixer.presentation.refused_entry.is_some(),
                "the refused entry must show its range hint"
            );
        });
    }
    // A valid entry in the still-open refused editor commits, closes it,
    // and lifts the refusal (the original -inf path below stays intact).
    type_and_commit(&view, cx, &editor, "-inf");
    let (value, editing) = gain(&view, cx);
    assert_eq!(value, 0., "a valid entry from the refused state lands");
    assert_eq!(editing, None, "a valid entry closes the editor");
    assert!(!view.update(cx, |shell, _| {
        shell.mixer.presentation.refused_entry.is_some()
    }));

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

    // An invalid entry changes nothing on blur and keeps the editor open on
    // the user's text; the refused state lasts until the text parses or the
    // user cancels it.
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
        assert_eq!(
            editing,
            Some(id),
            "an invalid blur keeps the editor open instead of silently closing"
        );
        view.update(cx, |shell, cx| {
            assert_eq!(editor.read(cx).value().as_ref(), rejected);
            let hint = shell
                .mixer
                .presentation
                .refused_entry
                .as_deref()
                .expect("a refused entry carries its range hint");
            assert!(
                hint.contains("120") && hint.contains("24") && hint.contains("-inf"),
                "the fader entry hint names the dB domain: {hint}"
            );
            // Cancel like Escape / moving on: the readout returns to the
            // published value and the next click reopens a clean editor.
            assert!(shell.cancel_open_entries(cx));
            cx.notify();
        });
        poll(&view, cx);
        assert_eq!(gain(&view, cx), (before, None));
        assert!(!view.update(cx, |shell, _| {
            shell.mixer.presentation.refused_entry.is_some()
        }));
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

    // Invalid text: the outside click changes nothing and the editor stays
    // open on the user's text, marked refused — the click does not discard
    // the entry behind the user's back.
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
        editing,
        Some(id),
        "an invalid outside click keeps the editor open instead of silently closing"
    );
    view.update(cx, |shell, cx| {
        assert_eq!(editor.read(cx).value().as_ref(), "abc");
        assert!(
            shell.mixer.presentation.refused_entry.is_some(),
            "the refused editor shows the range hint"
        );
    });

    // Moving on to another readout is allowed and ends the refused editor
    // without writing its text: the click lands the new editor cleanly.
    let other = view.update(cx, |shell, _| shell.mixer.presentation.order[1]);
    let other_center = cx.update(|window, _| window.find(readout_of(other)).bounds().center());
    click(&view, cx, other_center);
    let (value, editing) = gain(&view, cx);
    assert_eq!(value, before, "moving on leaves the first value untouched");
    assert_eq!(
        editing,
        Some(other),
        "the refused editor closed and the other readout took the edit slot"
    );
    view.update(cx, |shell, cx| {
        assert_eq!(shell.mixer.presentation.editing_value, Some(other));
        assert!(
            shell.mixer.presentation.refused_entry.is_none(),
            "the new editor starts clean"
        );
        let other_input = &shell.mixer.presentation.value_inputs[&other];
        assert_ne!(
            other_input.read(cx).value().as_ref(),
            "abc",
            "the new editor is prefilled from the snapshot, not the old draft"
        );
    });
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
fn balance_label_click_to_type_commits_valid_and_rejects_invalid(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    activate_window(cx);
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    let id = view.update(cx, |shell, _| shell.mixer.presentation.order[0]);
    let label = SharedString::from(format!("balance-label-{id:?}"));
    let editing_flag = |shell: &StudioShell| shell.mixer.presentation.editing_balance;
    let editor = view.update(cx, |shell, _| {
        shell.mixer.presentation.balance_inputs[&id].clone()
    });
    let balance =
        |view: &Entity<StudioShell>, cx: &mut VisualTestContext| -> (f64, Option<NodeId>) {
            view.update(cx, |shell, cx| {
                (
                    shell
                        .state
                        .read(cx)
                        .snapshot
                        .graph
                        .node(id)
                        .expect("strip node")
                        .mixer
                        .balance,
                    shell.mixer.presentation.editing_balance,
                )
            })
        };

    // Clicking the label opens the editor; it must not also map the click
    // position onto the balance (those handlers live on the track now).
    let editing = open_editor(&view, cx, label.clone(), editing_flag);
    assert_eq!(editing, id);
    let (value, _) = balance(&view, cx);
    assert_eq!(value, 0., "opening the editor must not move the balance");

    type_and_commit(&view, cx, &editor, "R25");
    let (value, editing) = balance(&view, cx);
    assert!((value - 0.25).abs() < 1e-9, "\"R25\" landed {value}");
    assert_eq!(editing, None);

    open_editor(&view, cx, label.clone(), editing_flag);
    type_and_commit(&view, cx, &editor, "C");
    let (value, _) = balance(&view, cx);
    assert_eq!(value, 0., "\"C\" recenters");

    // Focus loss runs the same commit path as Enter.
    open_editor(&view, cx, label.clone(), editing_flag);
    type_and_blur(&view, cx, &editor, "L 50");
    let (value, editing) = balance(&view, cx);
    assert!(
        (value + 0.5).abs() < 1e-9,
        "blur must commit \"L 50\", got {value}"
    );
    assert_eq!(editing, None, "blur closes the editor");
    open_editor(&view, cx, label.clone(), editing_flag);
    type_and_blur(&view, cx, &editor, "C");
    let (value, _) = balance(&view, cx);
    assert_eq!(value, 0., "a blurred \"C\" recenters");
    open_editor(&view, cx, label.clone(), editing_flag);
    type_and_blur(&view, cx, &editor, "150");
    let (value, editing) = balance(&view, cx);
    assert_eq!(value, 0., "an invalid blur changes nothing");
    assert_eq!(
        editing,
        Some(id),
        "an invalid blur keeps the balance editor open"
    );
    view.update(cx, |shell, cx| {
        assert_eq!(editor.read(cx).value().as_ref(), "150");
        let hint = shell
            .mixer
            .presentation
            .refused_entry
            .as_deref()
            .expect("the balance refusal names its grammar");
        assert!(
            hint.contains('C') && hint.contains("L / R") && hint.contains("100"),
            "the balance hint names the accepted grammar: {hint}"
        );
        assert!(shell.cancel_open_entries(cx));
        cx.notify();
    });
    poll(&view, cx);
    assert_eq!(balance(&view, cx), (0., None));

    open_editor(&view, cx, label, editing_flag);
    type_and_commit(&view, cx, &editor, "150");
    let (value, editing) = balance(&view, cx);
    assert_eq!(value, 0., "\"150\" is out of range and changes nothing");
    assert_eq!(editing, Some(id), "an invalid Enter keeps the editor open");
    // A valid balance label in the still-open refused editor lands and
    // closes it, lifting the refusal.
    type_and_commit(&view, cx, &editor, "L 25");
    let (value, editing) = balance(&view, cx);
    assert!((value + 0.25).abs() < 1e-9, "\"L 25\" landed {value}");
    assert_eq!(editing, None);
    assert!(!view.update(cx, |shell, _| {
        shell.mixer.presentation.refused_entry.is_some()
    }));
    finish_service(runtime);
}

#[gpui_kit::test]
fn node_gain_and_pan_readouts_commit_their_own_parameters(cx: &mut TestAppContext) {
    let (view, cx, runtime) = crate::ui::shell::test_harness::test_shell_with_gain_pan(cx);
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
        assert_eq!(
            shell.mixer.presentation.editing_node_gain,
            Some(gain_id),
            "an invalid node gain entry stays open with its text"
        );
        assert!(
            shell.mixer.presentation.refused_entry.is_some(),
            "the refused node gain shows the dB domain hint"
        );
        assert!(shell.cancel_open_entries(cx));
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

/// `docs/TODO.md` #2: Escape cancels an open numeric entry — including a
/// refused one — without writing back: the readout returns to the published
/// value and both the editing flag and the refusal clear.
#[gpui_kit::test]
fn escape_cancels_a_refused_fader_entry_without_writing_back(cx: &mut TestAppContext) {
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
    let before = view.update(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .node(id)
            .expect("strip node")
            .mixer
            .gain
    });
    open_editor(&view, cx, readout_of(id), |shell| {
        shell.mixer.presentation.editing_value
    });
    cx.update(|window, cx| {
        editor.update(cx, |input, cx| input.set_value("abc", window, cx));
        window.render_frame(cx);
    });
    cx.simulate_keystrokes("enter");
    poll(&view, cx);
    view.update(cx, |shell, cx| {
        assert_eq!(
            shell.mixer.presentation.editing_value,
            Some(id),
            "the refused entry must be open before Escape is tested"
        );
        assert!(shell.mixer.presentation.refused_entry.is_some());
        assert_eq!(editor.read(cx).value().as_ref(), "abc");
    });

    cx.simulate_keystrokes("escape");
    poll(&view, cx);
    view.update(cx, |shell, cx| {
        assert_eq!(
            shell.mixer.presentation.editing_value, None,
            "Escape closes the refused editor"
        );
        assert!(
            shell.mixer.presentation.refused_entry.is_none(),
            "Escape lifts the refusal so the next open starts clean"
        );
        assert_eq!(
            shell
                .state
                .read(cx)
                .snapshot
                .graph
                .node(id)
                .expect("strip node")
                .mixer
                .gain,
            before,
            "Escape writes nothing back"
        );
    });

    // Reopening prefills the published value again, not the cancelled "abc".
    open_editor(&view, cx, readout_of(id), |shell| {
        shell.mixer.presentation.editing_value
    });
    view.update(cx, |shell, cx| {
        assert_ne!(
            editor.read(cx).value().as_ref(),
            "abc",
            "a fresh open prefills from the snapshot after a cancel"
        );
        assert!(shell.mixer.presentation.refused_entry.is_none());
    });
    finish_service(runtime);
}

/// `docs/TODO.md` #2: an untouched entry commits nothing — pressing Enter on
/// the prefill closes the editor without a write-back or a journal step.
#[gpui_kit::test]
fn untouched_fader_entry_closes_without_writing_back(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1600.), px(1000.)));
    activate_window(cx);
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    poll(&view, cx);
    let id = view.update(cx, |shell, _| shell.mixer.presentation.order[0]);
    let (revision, can_undo) = view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph;
        (graph.candidate_revision, graph.can_undo)
    });
    open_editor(&view, cx, readout_of(id), |shell| {
        shell.mixer.presentation.editing_value
    });
    cx.update(|window, cx| window.render_frame(cx));
    cx.simulate_keystrokes("enter");
    poll(&view, cx);
    view.update(cx, |shell, cx| {
        assert_eq!(
            shell.mixer.presentation.editing_value, None,
            "Enter on the untouched prefill closes the editor"
        );
        assert!(shell.mixer.presentation.refused_entry.is_none());
        let graph = &shell.state.read(cx).snapshot.graph;
        assert_eq!(
            graph.candidate_revision, revision,
            "an untouched entry must not write back"
        );
        assert_eq!(graph.can_undo, can_undo, "and leaves no journal step");
    });
    finish_service(runtime);
}
