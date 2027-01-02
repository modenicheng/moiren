use super::*;

#[gpui_kit::test]
fn graph_wire_selection_shows_connection_properties_without_selecting_node(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime) = crate::ui::shell::test_harness::test_shell_with_gain_pan(cx);
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
    });
    let position = view.update(cx, |shell, _| {
        let (width, height) = shell
            .graph_view
            .canvas_size
            .expect("canvas has completed layout");
        assert!(
            width > 500. && height > 300.,
            "the drawing surface must fill the workspace"
        );
        assert!(
            shell.graph_view.camera.zoom > 0.5,
            "Fit must leave this four-node graph readable"
        );
        let frame = shell
            .graph_view
            .canvas_frame
            .read()
            .expect("prepared canvas frame");
        let wire = &frame.wires[0];
        let (x, y) = wire.points[wire.points.len() / 2];
        frame.bounds.origin + point(px(x), px(y))
    });
    // First click selects the wire; the second opens the inspector.
    cx.simulate_click(position, gpui_kit::Modifiers::default());
    cx.simulate_click(position, gpui_kit::Modifiers::default());
    cx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.find("matrix-inspector").visible());
        assert!(window.find("disconnect-route").visible());
    });
    view.update(cx, |shell, cx| {
        assert!(shell.selection.route.is_some());
        assert!(shell.selection.node.is_none());
        assert_eq!(
            shell.state.read(cx).snapshot.graph.graph.edges().len(),
            3,
            "selection never mutates topology"
        );
    });
    finish_service(runtime);
}

/// The connection inspector's Tap row is a real switch, not read-only text
/// (FRONTEND §7.2: one PRE/POST control per send; §7.5: the Graph, Mixer
/// and Matrix panel is one). The shared segmented control lands the same
/// structural edit the mixer's button does, and the published value moves
/// with it in both directions.
#[gpui_kit::test]
fn connection_inspector_switches_the_send_tap_through_the_segmented_control(
    cx: &mut gpui_kit::TestAppContext,
) {
    use moiren_core::graph::SendTap;
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
    });
    let position = view.update(cx, |shell, _| {
        let frame = shell
            .graph_view
            .canvas_frame
            .read()
            .expect("prepared canvas frame");
        let wire = &frame.wires[0];
        let (x, y) = wire.points[wire.points.len() / 2];
        frame.bounds.origin + point(px(x), px(y))
    });
    // First click selects the wire; the second opens the inspector.
    cx.simulate_click(position, gpui_kit::Modifiers::default());
    cx.simulate_click(position, gpui_kit::Modifiers::default());
    cx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.find("matrix-inspector").visible());
        assert!(
            window.find("route-tap-0").visible(),
            "the Pre-fader segment renders"
        );
        assert!(
            window.find("route-tap-1").visible(),
            "the Post-fader segment renders"
        );
    });
    let edge = view.update(cx, |shell, cx| {
        shell.state.read(cx).snapshot.graph.graph.edges()[0].id()
    });
    let tap_of = |view: &gpui_kit::Entity<StudioShell>, cx: &mut gpui_kit::VisualTestContext| {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell
                .state
                .read(cx)
                .snapshot
                .graph
                .graph
                .get_edge(edge)
                .expect("the selected wire still exists")
                .params()
                .tap
        })
    };
    assert_eq!(
        tap_of(&view, cx),
        SendTap::PostFader,
        "sends start post-fader"
    );
    cx.update(|window, cx| window.click("route-tap-0", cx));
    wait_until(Duration::from_secs(2), || {
        tap_of(&view, cx) == SendTap::PreFader
    });
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click("route-tap-1", cx);
    });
    wait_until(Duration::from_secs(2), || {
        tap_of(&view, cx) == SendTap::PostFader
    });
    finish_service(runtime);
}
