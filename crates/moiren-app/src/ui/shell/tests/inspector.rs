use super::*;

/// Inside the cached inspector panel, a keystroke into a nested editor only
/// updates the editor's `InputState` — nothing notifies the shell or changes
/// the panel key. The nested observer pool is the only path that can carry
/// the keystroke to the screen; a family missing from it blind-types (audit
/// SD-1).
#[gpui_kit::test]
fn inspector_panel_rebuilds_when_a_nested_editor_moves(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = crate::ui::shell::test_harness::test_shell_with_gain_pan(cx);
    cx.update(|window, cx| {
        window.resize(gpui_kit::size(px(1440.), px(900.)));
        window.render_frame(cx);
    });
    let gain = view.update(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == moiren_core::graph::NodeKind::Gain)
            .expect("fixed session graph holds a gain node")
            .id()
    });
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = pages::WorkspaceView::Page(pages::Page::Graph);
        shell.chrome.inspector_open = true;
        shell.selection.node = Some(gain);
        cx.notify();
    });
    settle_panels(cx);
    // Opening the editor changes the panel key; the second frame flushes that
    // key-change rebuild so the baseline counts only nested-driven rebuilds.
    cx.update(|window, cx| {
        window.click(
            gpui_kit::SharedString::from(format!("balance-label-{gain:?}")),
            cx,
        );
        window.render_frame(cx);
        window.render_frame(cx);
    });
    let input = view.update(cx, |shell, _| {
        assert_eq!(
            shell.mixer.presentation.editing_balance,
            Some(gain),
            "the editor must be open for the keystroke to be nested"
        );
        shell.mixer.presentation.balance_inputs[&gain].clone()
    });
    let before = view.read_with(cx, |shell, _| shell.trace.borrow().inspector_renders);
    // One keystroke's worth of editor movement: notifies the InputState and
    // nothing else. With the nested pool wired the panel rebuilds on the
    // gate's leading edge; without it the character never reaches the screen.
    cx.update(|window, cx| {
        input.update(cx, |input, cx| input.set_value("L 10", window, cx));
        window.render_frame(cx);
    });
    let after = view.read_with(cx, |shell, _| shell.trace.borrow().inspector_renders);
    // `set_value` moves value and cursor in separate model notifications, so
    // the exact pass count rides the gate; the regression is the flat counter
    // of an unobserved family, so "at least one rebuild" is the invariant.
    assert!(
        after > before,
        "the nested editor notification must rebuild the cached inspector"
    );
    finish_service(runtime);
}

/// The inspector's meter pipeline must stay wired together (audit HY-10,
/// design 17 hazard 9): the inspector's canvases register their tracks into
/// the frame the sidebar hot surface reads, and that layer paints every one.
/// A second `SharedFrame` of the same type at the assembly point compiles,
/// runs, and paints nothing forever with no runtime way to notice — the
/// failure that muted the flyout — so the surface itself must census what it
/// sees and what it paints.
#[gpui_kit::test]
fn inspector_hot_layer_paints_the_registered_meter_tracks(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = crate::ui::shell::test_harness::test_shell_with_gain_pan(cx);
    cx.update(|window, cx| {
        window.resize(gpui_kit::size(px(1440.), px(900.)));
        window.render_frame(cx);
    });
    let gain = view.update(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == moiren_core::graph::NodeKind::Gain)
            .expect("fixed session graph holds a gain node")
            .id()
    });
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = pages::WorkspaceView::Page(pages::Page::Graph);
        shell.chrome.inspector_open = true;
        shell.selection.node = Some(gain);
        cx.notify();
    });
    settle_panels(cx);
    // The selection's key change rebuilt the cached panel: `on_rebuild` reset
    // the frame and the fresh subtree's canvases re-registered their tracks;
    // the live hot layer paints them on every rendered frame after that.
    let (registered, painted) = view.update(cx, |shell, cx| {
        let meters = shell.inspector.read(cx).meter_layer.read(cx).surface();
        let meters = meters.borrow();
        (meters.registered_tracks(), meters.painted_tracks())
    });
    assert!(
        registered > 0,
        "the hot surface must see the inspector's registered meter tracks"
    );
    assert!(
        painted >= registered,
        "the hot layer must paint every registered track"
    );
    finish_service(runtime);
}

/// The EQ editor's live plot crosses the same cached/hot boundary as the
/// inspector meters: the cached panel freezes per-frame paint, so the plate
/// is registered there and painted by the sidebar's EQ plot layer. A layer
/// assembled with a different frame compiles and paints nothing forever, so
/// the surface censuses what it registers and what it paints — and the
/// analyzer trace is injected on the real observation path (the capture
/// fixture) to prove the paint path reads the curve rather than skipping it.
#[gpui_kit::test]
fn inspector_plot_layer_paints_the_registered_plate(cx: &mut gpui_kit::TestAppContext) {
    use crate::service::{AppRequest, GraphEdit};
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, cx| {
        window.resize(gpui_kit::size(px(1440.), px(900.)));
        window.render_frame(cx);
    });
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::EditGraph(GraphEdit::AddNode {
                kind: moiren_core::graph::NodeKind::Eq,
                channels: 2,
            }));
        });
    });
    let eq = wait_for(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell
                .state
                .read(cx)
                .snapshot
                .graph
                .graph
                .nodes()
                .iter()
                .find(|node| node.kind() == moiren_core::graph::NodeKind::Eq)
                .map(|node| node.id())
        })
    });
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = pages::WorkspaceView::Page(pages::Page::Graph);
        shell.chrome.inspector_open = true;
        shell.selection.node = Some(eq);
        cx.notify();
    });
    settle_panels(cx);
    // A real-shaped analyzer curve without a running session: the capture
    // fixture's injection path, not a substitute level.
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            let points: Vec<f32> = (0..96)
                .map(|index| -24. - 48. * (index as f32 / 95.).powi(2))
                .collect();
            state.node_spectra.inject_curve(eq, &points);
        });
        cx.notify();
    });
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
    });
    let (registered, painted) = view.update(cx, |shell, cx| {
        let plots = shell.inspector.read(cx).plot_layer.read(cx).surface();
        let plots = plots.borrow();
        (plots.registered_plots(), plots.painted_plots())
    });
    assert!(
        registered > 0,
        "the EQ plot layer must see the inspector's registered plate"
    );
    assert!(
        painted >= registered,
        "the EQ plot layer must paint every registered plate"
    );
    finish_service(runtime);
}

#[gpui_kit::test]
fn inspector_panel_fills_the_column_even_for_its_empty_state(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, cx| {
        window.resize(gpui_kit::size(px(1440.), px(900.)));
        window.render_frame(cx);
        window.render_frame(cx);
        // Nothing is selected: the graph inspector shows its empty state.
        view.update(cx, |shell, _| {
            assert!(shell.selection.node.is_none() && shell.selection.route.is_none());
        });
        assert!(window.find("inspector-empty").visible());
        // The placeholder illustration rides in a soft tile above the label.
        let art = window.find("inspector-empty-art").bounds();
        assert!(art.size.width > px(56.) && art.size.height > px(56.));
        // Regression: the empty state's panel used to be as short as its
        // label, leaving the rest of the sidebar column transparent so the
        // inspector merged into the workspace background.
        let panel = window.find("graph-inspector").bounds();
        let column = window.find("graph-page").bounds();
        assert_eq!(
            f32::from(panel.size.height),
            f32::from(column.size.height),
            "the panel must fill the sidebar column"
        );
        // The illustration sits roughly centered in the column (the heading
        // above it shifts the optical center up slightly), not at the top.
        let art_center = f32::from(art.origin.y + art.size.height / 2.);
        let panel_center = f32::from(panel.origin.y + panel.size.height / 2.);
        assert!(
            (art_center - panel_center).abs() < 24.,
            "empty state centers vertically ({art_center} vs {panel_center})"
        );
    });
    finish_service(runtime);
}
