use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext, point, px, size,
};

use super::Trigger;
use crate::service::{ExportDirection, ExportIntent, GraphEdit, ServiceContext};
use crate::ui::shell::test_harness::{finish_service, test_shell_with};
use moiren_core::graph::NodeKind;
use moiren_engine::node::VirtualEndpointId;

#[gpui_kit::test]
fn app_volume_opens_on_the_card_and_dismisses_without_opening_inspector(cx: &mut TestAppContext) {
    let mut context = ServiceContext::default();
    let node = context
        .graph
        .snapshot()
        .node_of_kind(NodeKind::Source)
        .unwrap()
        .0
        .id();
    context
        .graph
        .edit(GraphEdit::SetExports(vec![ExportIntent {
            endpoint_id: VirtualEndpointId::from_bytes([1; 16]),
            direction: ExportDirection::Playback,
            name: "Game audio".into(),
            channels: 2,
            enabled: true,
            binding: Some(node),
        }]))
        .unwrap();
    let (view, cx, runtime) = test_shell_with(cx, context);
    cx.update(|window, _| window.resize(size(px(1024.), px(720.))));
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        shell.graph_view.camera = crate::ui::pages::Camera {
            pan_x: 120.,
            pan_y: 90.,
            zoom: 0.8,
            adjusted: true,
        };
        cx.notify();
    });
    let render = |cx: &mut VisualTestContext| cx.update(|window, cx| window.render_frame(cx));
    let click = |cx: &mut VisualTestContext, position: Point<Pixels>| {
        cx.simulate_mouse_down(position, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());
    };
    render(cx);
    let button = view.read_with(cx, |shell, cx| {
        let frame = shell.graph_view.canvas_frame.read().unwrap();
        let card = frame
            .world
            .nodes
            .iter()
            .find(|card| card.node_id == Some(node))
            .unwrap();
        let trigger = Trigger::from_frame(&frame, &card.id).unwrap();
        assert!(trigger.still_bound(&shell.state.read(cx).snapshot));
        trigger.anchor(&frame).unwrap()
    });
    click(cx, button.center());
    render(cx);
    view.read_with(cx, |shell, _| {
        assert!(!shell.chrome.inspector_open);
        assert!(shell.graph_view.binding_menu.is_none());
        assert!(shell.graph_gestures.node_drag.is_none());
    });
    let popup = cx.update(|window, _| window.find("app-volume-popover").bounds());
    assert!(popup.top() >= button.bottom() || popup.bottom() <= button.top());
    click(cx, popup.center());
    render(cx);
    cx.update(|window, _| assert!(window.find("app-volume-popover").visible()));
    cx.simulate_keystrokes("escape");
    render(cx);
    cx.update(|window, _| assert!(window.try_find("app-volume-popover").is_none()));

    click(cx, button.center());
    render(cx);
    click(cx, point(px(16.), px(700.)));
    render(cx);
    cx.update(|window, _| assert!(window.try_find("app-volume-popover").is_none()));

    click(cx, button.center());
    render(cx);
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            let snapshot = std::sync::Arc::make_mut(&mut state.snapshot);
            std::sync::Arc::make_mut(&mut snapshot.graph).exports[0].endpoint_id =
                VirtualEndpointId::from_bytes([2; 16]);
        });
        cx.notify();
    });
    render(cx);
    view.read_with(cx, |shell, _| {
        assert!(shell.graph_view.app_volume.is_none())
    });
    cx.update(|window, _| assert!(window.try_find("app-volume-popover").is_none()));
    finish_service(runtime);
}
