//! The node inspector's destructive delete asks before it removes the node
//! (the repository's two-step confirmation pattern, design 28 R-10): the
//! first press arms the in-place question and changes nothing, a press past
//! the dead zone removes the node, and moving the selection retires the
//! question instead of letting an unrelated click confirm it.

use std::time::{Duration, Instant};

use gpui_kit::test::TestWindowExt;
use gpui_kit::{Entity, TestAppContext, VisualTestContext, px, size};

use crate::ui::inspector::{
    ArmedDanger, DANGER_DEAD_ZONE, DANGER_PATIENCE, DangerPress, DangerTarget, danger_press,
};
use crate::ui::pages::{Page, WorkspaceView};
use crate::ui::shell::StudioShell;
use crate::ui::shell::test_harness::{
    add_node_of_kind, finish_service, settle_panels, test_shell, wait_until,
};

/// The shared two-step boundaries are pure and time-parametered (the media
/// clear tests' shape): the dead zone swallows a press until exactly its
/// end, the answer confirms until patience expires, and another target
/// always starts a fresh question.
#[test]
fn the_danger_question_waits_out_its_dead_zone_and_patience() {
    let mut graph = moiren_core::graph::LogicalGraph::new();
    let node = graph
        .create_node(moiren_core::graph::NodeKind::Gain, 2)
        .unwrap();
    let other = graph
        .create_node(moiren_core::graph::NodeKind::Gain, 2)
        .unwrap();
    let armed_at = Instant::now();
    let target = DangerTarget::DeleteNode(node);
    let armed = ArmedDanger { target, armed_at };
    assert_eq!(
        danger_press(
            Some(armed),
            target,
            armed_at + DANGER_DEAD_ZONE - Duration::from_millis(1)
        ),
        DangerPress::DeadZone,
        "799 ms is still inside the dead zone"
    );
    assert_eq!(
        danger_press(Some(armed), target, armed_at + DANGER_DEAD_ZONE),
        DangerPress::Confirm,
        "800 ms is exactly past the dead zone"
    );
    assert_eq!(
        danger_press(
            Some(armed),
            target,
            armed_at + DANGER_PATIENCE - Duration::from_millis(1)
        ),
        DangerPress::Confirm,
        "2999 ms is still a live question"
    );
    assert_eq!(
        danger_press(Some(armed), target, armed_at + DANGER_PATIENCE),
        DangerPress::Arm,
        "3000 ms re-arms instead of confirming an expired question"
    );
    assert_eq!(
        danger_press(
            Some(armed),
            DangerTarget::DeleteNode(other),
            armed_at + Duration::from_secs(1)
        ),
        DangerPress::Arm,
        "another target never answers this question"
    );
}

fn frame(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
    });
}

/// Drives the state's mailbox until the dispatched removal publishes.
fn poll(view: &Entity<StudioShell>, cx: &mut VisualTestContext) {
    wait_until(Duration::from_secs(2), || {
        let pending = view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell.state.read(cx).pending_request
        });
        cx.update(|window, cx| window.render_frame(cx));
        !pending
    });
}

/// Puts one node in the inspector at a settled width and opens the panel.
fn inspect_node(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    kind: moiren_core::graph::NodeKind,
) -> moiren_core::graph::NodeId {
    let node = view.read_with(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == kind)
            .expect("the fixture has the requested node")
            .id()
    });
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Graph);
        shell.selection.node = Some(node);
        shell.selection.route = None;
        shell.chrome.inspector_open = true;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    settle_panels(cx);
    frame(cx);
    node
}

fn node_exists(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    node: moiren_core::graph::NodeId,
) -> bool {
    view.read_with(cx, |shell, cx| {
        shell.state.read(cx).snapshot.graph.node(node).is_some()
    })
}

fn age_question(view: &Entity<StudioShell>, cx: &mut VisualTestContext) {
    view.update(cx, |shell, cx| {
        shell.inspector.update(cx, |inspector, _| {
            let armed = inspector
                .danger
                .as_mut()
                .expect("the delete confirmation is armed");
            armed.armed_at = Instant::now() - Duration::from_secs(1);
        });
    });
}

/// The first press asks and leaves the graph alone; a press past the dead
/// zone removes the node. The question is the same two-step face the grid's
/// disconnect uses, so the two destructive edits behave alike.
#[gpui_kit::test]
fn delete_asks_in_place_before_it_removes_the_node(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    add_node_of_kind(&view, cx, moiren_core::graph::NodeKind::Gain, 2);
    let node = inspect_node(&view, cx, moiren_core::graph::NodeKind::Gain);
    // The locale is process-global and parallel tests switch it, so pin the
    // face by identity: the resting label and the armed question differ.
    let resting = cx.update(|window, _| window.find("remove-node").label().unwrap().to_string());

    cx.update(|window, cx| window.click("remove-node", cx));
    frame(cx);
    assert!(
        node_exists(&view, cx, node),
        "the first press only asks the question"
    );
    view.update(cx, |shell, cx| {
        assert!(
            shell.inspector.read(cx).danger.is_some(),
            "the delete question is armed"
        );
    });
    let armed_label =
        cx.update(|window, _| window.find("remove-node").label().unwrap().to_string());
    assert!(
        !armed_label.is_empty() && armed_label != resting,
        "the armed button asks its question: {armed_label} vs {resting}"
    );

    age_question(&view, cx);
    cx.update(|window, cx| window.click("remove-node", cx));
    poll(&view, cx);
    assert!(
        !node_exists(&view, cx, node),
        "the confirming press removes the node"
    );
    view.update(cx, |shell, cx| {
        assert!(
            shell.inspector.read(cx).danger.is_none(),
            "the question retires"
        );
    });
    finish_service(runtime);
}

/// The question belongs to the node the inspector showed when it armed: a
/// selection change retires it, so a later press on another node's delete
/// starts from a plain question instead of confirming the old one.
#[gpui_kit::test]
fn switching_nodes_retires_the_delete_question(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    add_node_of_kind(&view, cx, moiren_core::graph::NodeKind::Gain, 2);
    let gain = inspect_node(&view, cx, moiren_core::graph::NodeKind::Gain);
    cx.update(|window, cx| window.click("remove-node", cx));
    frame(cx);
    assert!(view.read_with(cx, |shell, cx| shell.inspector.read(cx).danger.is_some()));

    let source = view.read_with(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == moiren_core::graph::NodeKind::Source)
            .expect("the fixture has a Source")
            .id()
    });
    view.update(cx, |shell, cx| {
        shell.selection.node = Some(source);
        cx.notify();
    });
    frame(cx);
    view.update(cx, |shell, cx| {
        assert!(
            shell.inspector.read(cx).danger.is_none(),
            "a new selection retires the old question"
        );
    });
    assert!(node_exists(&view, cx, gain), "nothing was removed");
    finish_service(runtime);
}
