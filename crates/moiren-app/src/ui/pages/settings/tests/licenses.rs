//! The licenses card: collapsed by default, one click opens the embedded
//! text, and the open viewer lays out only the visible lines of the
//! multi-thousand-line third-party notice.

use gpui_kit::test::TestWindowExt;
use gpui_kit::{TestAppContext, VisualTestContext, size};

use super::{cached_frame, settings_rebuilds};
use crate::licenses::LicenseDocument;
use crate::ui::shell::test_harness::{finish_service, test_shell};

/// Opens Settings on the Diagnostics section with the licenses card in view.
fn open_diagnostics(cx: &mut VisualTestContext) {
    cx.simulate_resize(size(gpui_kit::px(1440.), gpui_kit::px(1100.)));
    cx.update(|window, cx| {
        window.click("open-settings", cx);
        window.click("settings-nav-diagnostics", cx);
    });
}

#[gpui_kit::test]
fn licenses_card_is_collapsed_by_default_and_opens_on_demand(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    open_diagnostics(cx);
    cx.update(|window, _| {
        assert!(window.find("licenses-moiren-toggle").visible());
        assert!(window.find("licenses-third-party-toggle").visible());
        assert!(
            window.try_find("licenses-viewer").is_none(),
            "no license text renders before the user opens one"
        );
    });
    // While collapsed the card is key-neutral state: a shell notification
    // replays the cached page instead of rebuilding it.
    let before = settings_rebuilds(&view, cx);
    view.update(cx, |_, cx| cx.notify());
    cached_frame(cx);
    assert_eq!(settings_rebuilds(&view, cx), before);

    cx.update(|window, cx| window.click("licenses-moiren-toggle", cx));
    cx.update(|window, _| {
        assert!(window.find("licenses-viewer").visible());
        assert_eq!(window.find("licenses-line-0").label(), Some("MIT License"));
        assert!(
            window.find("licenses-line-1").label().is_none(),
            "blank lines carry no label"
        );
        assert!(
            window
                .find("licenses-line-2")
                .label()
                .is_some_and(|line| line.contains("Moiren Contributors")),
            "the embedded Moiren copyright line is visible"
        );
    });

    // The third-party notice is thousands of lines; the viewer lays out only
    // the rows inside its viewport, so the far-away lines never exist.
    cx.update(|window, cx| window.click("licenses-third-party-toggle", cx));
    // Re-render once so the hoisted overlay picks up the freshly laid-out
    // viewer bounds.
    cx.update(|window, cx| window.render_frame(cx));
    cx.update(|window, _| {
        assert!(
            window
                .find("licenses-line-0")
                .label()
                .is_some_and(|line| line.starts_with("THIRD-PARTY LICENSES AND NOTICES")),
            "the third-party notice replaced the Moiren text"
        );
        assert!(
            window.try_find("licenses-line-2000").is_none(),
            "the viewer must stay virtualized"
        );
        assert!(window.find("licenses-line-1").visible());
        let viewer = window.find("licenses-viewer").bounds();
        let scrollbar = window.find("scrollbar-settings-licenses").bounds();
        assert!(
            (scrollbar.right() - viewer.right()).abs() <= gpui_kit::px(2.)
                && (scrollbar.top() - viewer.top()).abs() <= gpui_kit::px(2.)
                && (scrollbar.bottom() - viewer.bottom()).abs() <= gpui_kit::px(2.),
            "the hoisted licenses scrollbar ({scrollbar:?}) must align with the viewer ({viewer:?})"
        );
    });

    // Clicking the open document's toggle again closes the viewer.
    cx.update(|window, cx| window.click("licenses-third-party-toggle", cx));
    cx.update(|window, _| {
        assert!(window.try_find("licenses-viewer").is_none());
    });
    finish_service(runtime);
}

#[gpui_kit::test]
fn licenses_toggle_is_a_key_input_that_rebuilds_the_page_exactly_once(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    open_diagnostics(cx);
    let before = settings_rebuilds(&view, cx);

    // Mirrors the toggle's click path: a shell state write plus a plain
    // notify (the click itself re-renders the whole window).
    view.update(cx, |shell, cx| {
        shell.settings.licenses.toggle(LicenseDocument::ThirdParty);
        cx.notify();
    });
    cached_frame(cx);
    assert_eq!(
        settings_rebuilds(&view, cx),
        before + 1,
        "opening a document must rebuild the page exactly once"
    );
    assert!(cx.update(|window, _| window.find("licenses-viewer").visible()));

    view.update(cx, |_, cx| cx.notify());
    cached_frame(cx);
    assert_eq!(
        settings_rebuilds(&view, cx),
        before + 1,
        "a key-neutral notification must replay the cached page"
    );

    view.update(cx, |shell, cx| {
        shell.settings.licenses.toggle(LicenseDocument::ThirdParty);
        cx.notify();
    });
    cached_frame(cx);
    assert_eq!(
        settings_rebuilds(&view, cx),
        before + 2,
        "closing the document must rebuild the page exactly once"
    );
    assert!(
        cx.update(|window, _| window.try_find("licenses-viewer").is_none()),
        "the closed viewer no longer renders"
    );
    finish_service(runtime);
}
