use super::*;

#[gpui_kit::test]
fn graph_wire_selection_shows_connection_properties_without_selecting_node(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime) = test_shell(cx);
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
