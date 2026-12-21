// Mixer tests: routing actions, send editing, and routing row selection.
use super::support::*;
use super::*;

#[gpui_kit::test]
fn routing_actions_preserve_send_gain_select_the_edge_and_keep_apply_explicit(
    cx: &mut TestAppContext,
) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    let (edge, gain, dst, ports) = view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        let edge = &graph.edges()[0];
        (
            edge.id(),
            edge.params().gain,
            edge.dst(),
            (edge.src_port(), edge.dst_port()),
        )
    });
    cx.update(|window, cx| window.click(SharedString::from(format!("send-mute-{edge:?}")), cx));
    poll(&view, cx);
    view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph;
        let edge = graph.graph.get_edge(edge).unwrap();
        assert!(edge.params().mute);
        assert_eq!(edge.params().gain, gain);
        assert_eq!(graph.active_revision, None);
    });
    cx.update(|window, cx| window.click(SharedString::from(format!("input-{edge:?}")), cx));
    view.update(cx, |shell, _| {
        assert_eq!(shell.selection.route, Some(ports));
        assert!(shell.chrome.inspector_open);
        assert_eq!(shell.selection.node, None);
    });
    // Closing the inspector restores room without changing route identity.
    view.update(cx, |shell, cx| {
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    let (slider, bounds) = view.update(cx, |shell, cx| {
        let slider = shell.mixer.presentation.faders[&dst].state.clone();
        let bounds = slider.read(cx).bounds();
        (slider, bounds)
    });
    let minus_six = FaderScale::position(10f64.powf(-6. / 20.));
    let target = point(
        bounds.center().x,
        bounds.top() + bounds.size.height * minus_six,
    );
    cx.simulate_mouse_down(target, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(target, MouseButton::Left, Modifiers::default());
    poll(&view, cx);
    view.update(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph;
        let db = 20. * graph.node(dst).unwrap().mixer.gain.log10();
        assert!(
            (db + 6.).abs() < 0.02,
            "shared inverse pointer mapping produced {db} dB"
        );
        assert!(slider.read(cx).value().end().is_finite());
        assert_eq!(graph.active_revision, None);
    });
    finish_service(runtime);
}

/// The strip's 18 px icon controls are real buttons (D6): the dense box is a
/// deliberate mixer exception, but it still joins the tab order, takes
/// keyboard focus and activates from Enter/Space. The pointer press must not
/// leak to the row underneath and select its route.
#[gpui_kit::test]
fn routing_icon_buttons_take_focus_and_activate_from_the_keyboard(cx: &mut TestAppContext) {
    use moiren_core::graph::SendTap;

    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    show_mixer(&view, cx);
    let edge = view.update(cx, |shell, cx| {
        shell.state.read(cx).snapshot.graph.graph.edges()[0].id()
    });

    // Send mute: the pointer press focuses the arrow and mutes; Enter runs
    // the same request path and unmutes.
    let mute = SharedString::from(format!("send-mute-{edge:?}"));
    cx.update(|window, cx| {
        window.click(mute.clone(), cx);
        assert_eq!(
            window.find(mute.clone()).focused(),
            Some(true),
            "the send mute control must take keyboard focus"
        );
    });
    poll(&view, cx);
    view.update(cx, |shell, cx| {
        assert!(
            shell
                .state
                .read(cx)
                .snapshot
                .graph
                .graph
                .get_edge(edge)
                .unwrap()
                .params()
                .mute
        );
        assert_eq!(
            shell.selection.route, None,
            "the icon press must not select the row underneath"
        );
    });
    cx.update(|window, cx| window.press("enter", cx));
    poll(&view, cx);
    view.update(cx, |shell, cx| {
        assert!(
            !shell
                .state
                .read(cx)
                .snapshot
                .graph
                .graph
                .get_edge(edge)
                .unwrap()
                .params()
                .mute,
            "Enter must toggle the same send mute a click does"
        );
    });

    // PRE/POST: the shared ghost button keeps its 18 px box and activates
    // from Space without selecting the send row.
    let tap = SharedString::from(format!("send-pre-{edge:?}"));
    cx.update(|window, cx| {
        window.click(tap.clone(), cx);
        assert_eq!(
            window.find(tap.clone()).focused(),
            Some(true),
            "the PRE/POST control must take keyboard focus"
        );
    });
    poll(&view, cx);
    view.update(cx, |shell, cx| {
        assert_eq!(
            shell
                .state
                .read(cx)
                .snapshot
                .graph
                .graph
                .get_edge(edge)
                .unwrap()
                .params()
                .tap,
            SendTap::PreFader
        );
        assert_eq!(
            shell.selection.route, None,
            "the PRE/POST press must not select the send row"
        );
    });
    cx.update(|window, cx| window.press("space", cx));
    poll(&view, cx);
    view.update(cx, |shell, cx| {
        assert_eq!(
            shell
                .state
                .read(cx)
                .snapshot
                .graph
                .graph
                .get_edge(edge)
                .unwrap()
                .params()
                .tap,
            SendTap::PostFader,
            "Space must toggle PRE/POST back"
        );
    });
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
                px(super::routing::IO_COLLAPSED_H)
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

    // An invalid entry changes nothing on blur, and still closes.
    open(&view, cx);
    type_and_blur(&view, cx, &editor, "abc");
    let (value, editing) = gain(&view, cx);
    assert!(
        (20. * value.log10() + 18.5).abs() < 1e-9,
        "an invalid blur changes nothing"
    );
    assert_eq!(editing, None);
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

/// A routing row's click selects the edge; its double click jumps to the
/// Graph page with the same wire selected.
#[gpui_kit::test]
fn routing_rows_select_and_double_click_jumps_to_the_graph(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    show_mixer(&view, cx);
    let (edge, ports) = view.update(cx, |shell, cx| {
        let edge = &shell.state.read(cx).snapshot.graph.graph.edges()[0];
        (edge.id(), (edge.src_port(), edge.dst_port()))
    });
    // Single click selects on the input row.
    cx.update(|window, cx| {
        window.click(SharedString::from(format!("input-{edge:?}")), cx);
    });
    view.update(cx, |shell, _| {
        assert_eq!(shell.selection.route, Some(ports));
        assert!(shell.chrome.inspector_open);
        assert!(matches!(
            shell.presentation.workspace,
            WorkspaceView::Page(Page::Mixer)
        ));
    });
    // Double click jumps on both rows.
    cx.update(|window, cx| {
        window.double_click(SharedString::from(format!("input-{edge:?}")), cx);
    });
    view.update(cx, |shell, _| {
        assert!(matches!(
            shell.presentation.workspace,
            WorkspaceView::Page(Page::Graph)
        ));
        assert_eq!(shell.selection.route, Some(ports));
    });
    cx.update(|window, cx| {
        view.update(cx, |shell, cx| {
            shell.presentation.workspace = WorkspaceView::Page(Page::Mixer);
            cx.notify();
        });
        window.render_frame(cx);
    });
    cx.update(|window, cx| {
        window.double_click(SharedString::from(format!("send-row-{edge:?}")), cx);
    });
    view.update(cx, |shell, _| {
        assert!(matches!(
            shell.presentation.workspace,
            WorkspaceView::Page(Page::Graph)
        ));
    });
    finish_service(runtime);
}

/// The send bar's whole value chain is one number: the pointer fraction the
/// kit reports becomes the slider value, the fill paints that same fraction,
/// and the committed gain is that fraction's inverse through the shared
/// scale — so the bar lands exactly under the mouse in both directions.
/// (Regression: the fill once re-derived its width through a dB detour that
/// was not in the drag's value space, so the painted bar barely moved.)
#[gpui_kit::test]
fn send_bar_drag_paints_and_commits_the_pointer_fraction(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    show_mixer(&view, cx);
    let edge = view.update(cx, |shell, cx| {
        shell.state.read(cx).snapshot.graph.graph.edges()[0].id()
    });
    let (origin, loud, quiet) = cx.update(|window, _| {
        let bounds = window
            .find(SharedString::from(format!("send-track-{edge:?}")))
            .bounds();
        let at = |fraction: f32| {
            point(
                bounds.left() + bounds.size.width * fraction,
                bounds.top() + px(2.),
            )
        };
        (at(0.), at(0.75), at(0.10))
    });
    cx.simulate_mouse_down(origin, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(loud, Some(MouseButton::Left), Modifiers::default());
    cx.update(|window, cx| window.render_frame(cx));
    cx.simulate_mouse_move(quiet, Some(MouseButton::Left), Modifiers::default());
    cx.update(|window, cx| window.render_frame(cx));
    cx.simulate_mouse_up(quiet, MouseButton::Left, Modifiers::default());
    poll(&view, cx);
    // The slider value — the number the fill paints — sits at the pointer's
    // final fraction, and the graph carries the gain of that same fraction.
    view.update(cx, |shell, cx| {
        let value = shell.mixer.presentation.sends[&edge]
            .state
            .read(cx)
            .value()
            .end();
        assert!(
            (value - 0.10).abs() < 0.01,
            "the fill fraction follows the pointer: {value}"
        );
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
        let expected = send_gain(0.10);
        assert!(
            (gain - expected).abs() < 0.01,
            "the committed gain is the pointer fraction's gain: {gain} vs {expected}"
        );
    });
    // The painted bar itself: the fill's width is the same fraction of the
    // track, measured in pixels — the regression this pins is the paint, not
    // just the value underneath it.
    let fill = view.update(cx, |shell, _| {
        SharedString::from(format!(
            "send-fill-{}",
            shell.mixer.presentation.sends[&edge].state.entity_id()
        ))
    });
    cx.update(|window, _| {
        let track = window
            .find(SharedString::from(format!("send-track-{edge:?}")))
            .bounds();
        let fill = window.find(fill).bounds();
        let fraction = fill.size.width / track.size.width;
        assert!(
            (fraction - 0.10).abs() < 0.01,
            "the painted fill sits at the pointer fraction: {fraction}"
        );
    });
    finish_service(runtime);
}
