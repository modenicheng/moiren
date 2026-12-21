// Mixer tests: balance drag, wheel steps, and label editing.
use super::support::*;
use super::*;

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
    assert_eq!(editing, None, "an invalid blur still closes the editor");

    open_editor(&view, cx, label, editing_flag);
    type_and_commit(&view, cx, &editor, "150");
    let (value, editing) = balance(&view, cx);
    assert_eq!(value, 0., "\"150\" is out of range and changes nothing");
    assert_eq!(editing, None);
    finish_service(runtime);
}
