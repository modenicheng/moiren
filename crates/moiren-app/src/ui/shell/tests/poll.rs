// Shell tests: poll reconciliation, visibility heal, and the compact breakpoint.
use super::*;

/// The control-side poll is the reconciler between the shell's visibility
/// flag and the platform (issue #79). The flag's event-fed writer is gpui's
/// visibility observer, which only hears what the platform reports, and a
/// change the platform never reports leaves it `false` for good: frames stop
/// arming and the poll pumps every meter as hidden. The poll keeps running
/// while frames are disarmed, so one tick must heal the flag — which
/// re-opens the frame gate — and request exactly one repaint, without
/// rebuilding the cached panels, while a stale flag alone and a reconciled
/// tick request nothing.
#[gpui_kit::test]
fn poll_heals_a_stale_visibility_flag_and_repaints_once(cx: &mut gpui_kit::TestAppContext) {
    let (desktop, weak, window, mailbox) = desktop_window(cx);
    let shell = weak.upgrade().expect("live shell");
    // A running session, so the frame gate reads the flag alone: the page is
    // Graph, and every meter rests (no signal behind the snapshot).
    let running = {
        let mut snapshot =
            (*cx.update(|cx| shell.read(cx).state.read(cx).snapshot.clone())).clone();
        snapshot.phase = crate::service::SessionPhase::Running;
        snapshot
    };
    mailbox.publish(running);
    settle(&shell, window, cx);
    // The warm-up tick drains the publish (a notify of its own) and
    // reconciles the empty subscription tables; from here on an idle tick
    // requests nothing.
    tick(&desktop, cx);
    cached_frame(window, cx);
    let notified = notify_counter(&shell, cx);
    let quiet = notified.get();
    let idle = rebuilds(&shell, cx);
    tick(&desktop, cx);
    cached_frame(window, cx);
    assert_eq!(
        notified.get(),
        quiet,
        "an idle tick must not request a repaint"
    );
    assert_eq!(rebuilds(&shell, cx), idle);
    // A change the platform never reported: it presents the window (the test
    // platform reports `Visible`), but the observer never ran, so the frame
    // gate is shut over a presented window.
    shell.update(cx, |shell, _| shell.presentation.visible = false);
    assert!(
        !shell.read_with(cx, |shell, cx| shell.frames_eligible(cx)),
        "the stale flag must shut the frame gate"
    );
    cached_frame(window, cx);
    assert_eq!(notified.get(), quiet, "a stale flag alone must not repaint");
    // One tick reconciles the flag with the platform, which re-opens the
    // gate...
    tick(&desktop, cx);
    assert!(visible(&shell, cx), "the poll must heal the stale flag");
    assert!(
        shell.read_with(cx, |shell, cx| shell.frames_eligible(cx)),
        "the healed flag must re-open the frame gate"
    );
    // ...and requests exactly one repaint; the cached panels splice instead
    // of rebuilding.
    assert_eq!(
        notified.get(),
        quiet + 1,
        "the heal must request exactly one repaint"
    );
    cached_frame(window, cx);
    assert_eq!(
        rebuilds(&shell, cx),
        idle,
        "the heal must not rebuild the cached panels"
    );
    // With the flag consistent again, the next tick requests nothing.
    tick(&desktop, cx);
    cached_frame(window, cx);
    assert_eq!(
        notified.get(),
        quiet + 1,
        "a reconciled tick must not request a repaint"
    );
    assert_eq!(rebuilds(&shell, cx), idle);
}

/// The reverse disagreement heals the same way: a flag that says visible
/// over a window the platform is not presenting (a lost hide report) is
/// reconciled to `false` on the next tick, owing the one repaint the
/// observer path makes for that change of state.
#[gpui_kit::test]
fn poll_heals_a_stale_visible_flag_over_a_hidden_window(cx: &mut gpui_kit::TestAppContext) {
    let (desktop, weak, window, _mailbox) = desktop_window(cx);
    let shell = weak.upgrade().expect("live shell");
    settle(&shell, window, cx);
    tick(&desktop, cx);
    cached_frame(window, cx);
    let notified = notify_counter(&shell, cx);
    let quiet = notified.get();
    let idle = rebuilds(&shell, cx);
    // The platform hides the window and the observer follows...
    cx.simulate_window_visibility_change(window, gpui_kit::WindowVisibility::Hidden);
    assert_eq!(notified.get(), quiet + 1, "the observer's own notify");
    cached_frame(window, cx);
    assert!(!visible(&shell, cx));
    // ...but had that report been lost, the flag would say visible over the
    // hidden window until the next tick reconciles it...
    shell.update(cx, |shell, _| shell.presentation.visible = true);
    tick(&desktop, cx);
    assert!(
        !visible(&shell, cx),
        "the poll must reconcile the flag with the hidden platform state"
    );
    // ...owing the one repaint the observer path makes for that change.
    assert_eq!(
        notified.get(),
        quiet + 2,
        "the reconcile owes the observer path's one repaint"
    );
    cached_frame(window, cx);
    assert_eq!(
        rebuilds(&shell, cx),
        idle,
        "the reconcile must not rebuild the cached panels"
    );
    tick(&desktop, cx);
    cached_frame(window, cx);
    assert_eq!(
        notified.get(),
        quiet + 2,
        "a reconciled tick must not request a repaint"
    );
    assert_eq!(rebuilds(&shell, cx), idle);
}

/// The reconciler must never show a window the platform is not presenting
/// (issue #79). A window the platform reports hidden keeps the flag `false`
/// across ticks; a window hidden to the tray is removed and its shell
/// released, so the poll has no presentation left to reconcile and must not
/// resurrect anything; and reopening from the tray builds a fresh shell that
/// starts visible. The test holds the shell weakly throughout, so it is the
/// window's removal, not the test, that releases it.
#[gpui_kit::test]
fn poll_never_flips_a_window_hidden_to_tray_back_to_visible(cx: &mut gpui_kit::TestAppContext) {
    let (desktop, weak, window, _mailbox) = desktop_window(cx);
    let flag = |cx: &mut gpui_kit::TestAppContext| weak.upgrade().map(|shell| visible(&shell, cx));
    assert_eq!(flag(cx), Some(true), "a fresh window starts visible");
    // The platform reports the window hidden — what an intentional hide
    // does on every platform — and the observer follows. Ticks then keep the
    // flag false: the reconciler only ever writes what the platform says.
    cx.simulate_window_visibility_change(window, gpui_kit::WindowVisibility::Hidden);
    cached_frame(window, cx);
    assert_eq!(flag(cx), Some(false));
    tick(&desktop, cx);
    assert_eq!(
        flag(cx),
        Some(false),
        "a tick must not flip a hidden window back to visible"
    );
    cx.simulate_window_visibility_change(window, gpui_kit::WindowVisibility::Visible);
    cached_frame(window, cx);
    assert_eq!(flag(cx), Some(true));
    // Hide to the tray: the window is removed and the shell released, so a
    // tick has nothing left to reconcile or resurrect.
    cx.update(|cx| {
        window
            .update(cx, |_, window, cx| {
                weak.update(cx, |shell, cx| shell.close_window(window, cx))
                    .unwrap();
            })
            .unwrap();
    });
    cx.run_until_parked();
    assert!(cx.windows().is_empty());
    assert!(
        cx.update(|cx| desktop.read(cx).shell.clone().is_none()),
        "the hidden window's shell must be released"
    );
    for _ in 0..3 {
        tick(&desktop, cx);
        assert!(
            cx.windows().is_empty(),
            "a poll tick must not recreate the hidden window"
        );
    }
    assert!(cx.update(|cx| desktop.read(cx).shell.clone().is_none()));
    // Reopen from the tray: the new shell starts visible and stays so.
    cx.update(|cx| desktop.update(cx, |desktop, cx| desktop.show_window(cx).unwrap()));
    let reopened = cx.update(|cx| desktop.read(cx).shell.clone().unwrap());
    reopened
        .update(cx, |shell, _| {
            shell.preferences.path = None;
            shell.autosave.path = None;
        })
        .unwrap();
    assert_eq!(
        reopened.upgrade().map(|shell| visible(&shell, cx)),
        Some(true),
        "the reopened window must start visible"
    );
    tick(&desktop, cx);
    assert_eq!(
        reopened.upgrade().map(|shell| visible(&shell, cx)),
        Some(true),
        "a presented window must stay visible"
    );
}

/// The compact breakpoint adaptation is enter-only (design 21 §2): crossing
/// below [`theme::COMPACT_BREAKPOINT`] collapses the side panels, but growing
/// back above it must leave them exactly as the compact session left them.
/// The old transition also force-restored `sidebar_open`/`inspector_open` on
/// exit, reopening panels the user had closed — before shrinking, or while
/// compact — and re-clobbering both flags on every rapid crossing.
#[gpui_kit::test]
fn compact_breakpoint_collapses_on_enter_and_exit_leaves_panels_alone(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime) = test_shell(cx);
    // `simulate_resize` drives the real viewport-size callback the shell's
    // breakpoint check reads; the harness `window.resize` only moves bounds.
    cx.simulate_resize(gpui_kit::size(px(1440.), px(900.)));
    cx.update(|window, cx| window.render_frame(cx));
    view.update(cx, |shell, _| {
        assert!(!shell.chrome.compact, "1440 sits above the breakpoint");
        assert!(shell.chrome.sidebar_open && shell.chrome.inspector_open);
    });
    // Entering compact collapses both panels.
    cx.simulate_resize(gpui_kit::size(px(1024.), px(720.)));
    cx.update(|window, cx| window.render_frame(cx));
    view.update(cx, |shell, _| {
        assert!(shell.chrome.compact, "1024 sits below the breakpoint");
        assert!(!shell.chrome.sidebar_open && !shell.chrome.inspector_open);
    });
    // Leaving compact restores nothing: the panels stay closed.
    cx.simulate_resize(gpui_kit::size(px(1440.), px(900.)));
    cx.update(|window, cx| window.render_frame(cx));
    view.update(cx, |shell, _| {
        assert!(!shell.chrome.compact);
        assert!(
            !shell.chrome.sidebar_open && !shell.chrome.inspector_open,
            "the exit transition must not force the panels open"
        );
    });
    // A second entry re-applies the collapse, and a user arrangement made
    // while compact (the rail handle re-opens the library, the inspector
    // stays shut) survives the next exit unchanged.
    cx.simulate_resize(gpui_kit::size(px(1024.), px(720.)));
    cx.update(|window, cx| window.render_frame(cx));
    view.update(cx, |shell, _| {
        assert!(shell.chrome.compact);
        assert!(!shell.chrome.sidebar_open && !shell.chrome.inspector_open);
        shell.chrome.sidebar_open = true;
    });
    cx.simulate_resize(gpui_kit::size(px(1440.), px(900.)));
    cx.update(|window, cx| window.render_frame(cx));
    view.update(cx, |shell, _| {
        assert!(!shell.chrome.compact);
        assert!(
            shell.chrome.sidebar_open,
            "the user-opened library stays open"
        );
        assert!(
            !shell.chrome.inspector_open,
            "the closed inspector stays closed"
        );
    });
    finish_service(runtime);
}
