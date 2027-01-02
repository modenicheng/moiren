//! Matrix page scroll tests. The page renders uncached (the scroll offset is
//! no longer a cache key: a scroll-coupled cache rebuilt every cell per wheel
//! step and let the frozen headers overshoot the clamp edge while the grid
//! never followed), so these pin the header/body scroll contract instead:
//! headers sit exactly on the offset the body applies — mid-range and at the
//! clamp edges.

use std::time::{Duration, Instant};

use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    Entity, ScrollDelta, SharedString, TestAppContext, VisualTestContext, point, px, size,
};

use super::connection::{RouteVerdict, route_verdict};
use super::{Page, WorkspaceView, input_columns};
use crate::service::{AppRequest, GraphEdit};
use crate::ui::shell::StudioShell;
use crate::ui::shell::test_harness::{finish_service, settle_panels, test_shell, wait_until};
use moiren_core::graph::{LogicalGraph, NodeId, PortId};

/// One frame: notified views re-render and the scroll containers re-clamp.
fn frame(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
    });
}

/// Drives the state's mailbox until the dispatched request publishes, like
/// the mixer suite's helper: the dispatch rides the mailbox and only a poll
/// consumes it.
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

/// Header/body alignment: the frozen header strips must sit on the same
/// offset the grid body applies, header column 0 on body column 0 and header
/// row 0 on body row 0. Compared with sub-pixel tolerance: the body's offset
/// is pixel-snapped at prepaint, the headers' is not.
fn assert_headers_align_with_body(cx: &mut VisualTestContext) {
    let ((strip_x, cell_x), (strip_y, cell_y)) = cx.update(|window, _| {
        let column = window.find("matrix-column-header-strip").bounds();
        let row = window.find("matrix-row-header-strip").bounds();
        let cell = window.find("route-0-0").bounds();
        (
            (column.origin.x, cell.origin.x),
            (row.origin.y, cell.origin.y),
        )
    });
    assert!(
        (strip_x - cell_x).abs() < px(1.),
        "column header must track the body x offset ({strip_x} vs {cell_x})"
    );
    assert!(
        (strip_y - cell_y).abs() < px(1.),
        "row header must track the body y offset ({strip_y} vs {cell_y})"
    );
}

/// Opens the Matrix page on a settled shell.
fn open_matrix_page(view: &Entity<StudioShell>, cx: &mut VisualTestContext) {
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Matrix);
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    cx.update(|window, cx| window.render_frame(cx));
    // The inspector's closing spring notifies its way through the first
    // second; let it finish before measuring anything.
    settle_panels(cx);
}

/// Fills the grid until it overflows both axes: sixteen 2-channel gains on
/// top of the default session, each waited through the service's publish.
fn grow_grid(view: &Entity<StudioShell>, cx: &mut VisualTestContext) {
    for _ in 0..16 {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| {
                state.dispatch(AppRequest::EditGraph(GraphEdit::AddNode {
                    kind: moiren_core::graph::NodeKind::Gain,
                    channels: 2,
                }));
            });
            cx.notify();
        });
        poll(view, cx);
    }
    wait_until(Duration::from_secs(3), || {
        view.read_with(cx, |shell, cx| {
            shell.state.read(cx).snapshot.graph.graph.nodes().len() == 18
        })
    });
    frame(cx);
}

/// Adds an unconnected stereo Gain after the page is open. The default
/// session chain wires every input, so the connect tests need a free
/// destination of matching width that the fixed chain does not provide.
fn add_spare_gain(view: &Entity<StudioShell>, cx: &mut VisualTestContext) {
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::EditGraph(GraphEdit::AddNode {
                kind: moiren_core::graph::NodeKind::Gain,
                channels: 2,
            }));
        });
        cx.notify();
    });
    poll(view, cx);
}

/// The header/body scroll contract, mid-range and at the clamp edge. The old
/// page broke the clamp half of this: the headers read an unclamped offset at
/// render while the body clamps at prepaint, so an overscroll showed the
/// header overshoot then snap back while the grid never followed.
#[gpui_kit::test]
fn matrix_headers_track_the_grid_scroll_through_the_clamp(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    open_matrix_page(&view, cx);
    grow_grid(&view, cx);

    // Mid-range: exact pixel scrolls move header and body together. One axis
    // per event: the scroll handler only applies the dominant axis of a
    // diagonal delta.
    cx.update(|window, cx| {
        window.scroll(
            "matrix-grid",
            ScrollDelta::Pixels(point(px(-200.), px(0.))),
            cx,
        );
        window.scroll(
            "matrix-grid",
            ScrollDelta::Pixels(point(px(0.), px(-150.))),
            cx,
        );
    });
    frame(cx);
    assert_headers_align_with_body(cx);

    // Overscroll far past both edges: the body clamps at its prepaint, and
    // the headers must land on that same clamp — the last cell's edges meet
    // the grid viewport's edges.
    cx.update(|window, cx| {
        window.scroll(
            "matrix-grid",
            ScrollDelta::Pixels(point(px(0.), px(-100_000.))),
            cx,
        );
        window.scroll(
            "matrix-grid",
            ScrollDelta::Pixels(point(px(-100_000.), px(0.))),
            cx,
        );
    });
    frame(cx);
    assert_headers_align_with_body(cx);

    let (outputs, inputs) = view.read_with(cx, |shell, cx| {
        let graph = &shell.state.read(cx).snapshot.graph.graph;
        let inputs = graph
            .nodes()
            .iter()
            .map(|node| node.inputs().len())
            .sum::<usize>();
        let outputs = graph
            .nodes()
            .iter()
            .map(|node| node.outputs().len())
            .sum::<usize>();
        (outputs, inputs)
    });
    cx.update(|window, _| {
        let grid = window.find("matrix-grid").bounds();
        let last = window
            .find(SharedString::from(format!(
                "route-{}-{}",
                outputs - 1,
                inputs - 1
            )))
            .bounds();
        assert_eq!(
            last.bottom(),
            grid.bottom(),
            "the clamped body must end at the viewport's bottom edge"
        );
        assert_eq!(
            last.right(),
            grid.right(),
            "the clamped body must end at the viewport's right edge"
        );
    });
    finish_service(runtime);
}

/// A sidechain column wears its mark as an untruncated header chip and its
/// cells name the destination with the " · SC" suffix, while a main input
/// column's cells keep the bare node name — otherwise a screen reader
/// cannot tell the columns of one node apart (design 27 R-8).
#[gpui_kit::test]
fn a_sidechain_column_wears_its_mark_and_names_its_cells(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::EditGraph(GraphEdit::AddNode {
                kind: moiren_core::graph::NodeKind::Compressor,
                channels: 2,
            }));
        });
        cx.notify();
    });
    poll(&view, cx);
    open_matrix_page(&view, cx);

    // The three indices straight off the snapshot: the Compressor's main
    // and sidechain columns are their positions in `input_columns` (every
    // node's inputs in order), and the Source's row is the number of output
    // ports before it (rows unfold every node's outputs in node order).
    // The display names come from the same snapshot the page reads.
    let (source_row, main_column, mark_column, source, compressor) =
        view.read_with(cx, |shell, cx| {
            let snapshot = shell.state.read(cx).snapshot.graph.clone();
            let graph = &snapshot.graph;
            let compressor = graph
                .nodes()
                .iter()
                .find(|node| node.kind() == moiren_core::graph::NodeKind::Compressor)
                .unwrap()
                .id();
            let columns = input_columns(graph);
            let main_column = columns
                .iter()
                .position(|(node, _, port)| {
                    node.id() == compressor && port.kind() == moiren_core::graph::PortKind::Main
                })
                .unwrap();
            let mark_column = columns
                .iter()
                .position(|(node, _, port)| {
                    node.id() == compressor
                        && port.kind() == moiren_core::graph::PortKind::Sidechain
                })
                .unwrap();
            let mut source = None;
            let mut source_row = 0;
            for node in graph.nodes() {
                if node.kind() == moiren_core::graph::NodeKind::Source {
                    source = Some(node.id());
                    break;
                }
                source_row += node.outputs().len();
            }
            let source = snapshot.node(source.unwrap()).unwrap().label.clone();
            let compressor = snapshot.node(compressor).unwrap().label.clone();
            (source_row, main_column, mark_column, source, compressor)
        });
    frame(cx);
    cx.update(|window, _| {
        let chip = window.find(SharedString::from(format!("matrix-col-sc-{mark_column}")));
        assert!(
            chip.visible(),
            "the sidechain column's mark chip must be on screen"
        );
        let chip = chip.bounds();
        // Inside its own header cell: the chip names the column it sits in
        // and never leaves it, however long the node's name is.
        let strip = window.find("matrix-column-header-strip").bounds();
        let cell_left = strip.origin.x + px(mark_column as f32 * 112.);
        let cell_right = strip.origin.x + px((mark_column as f32 + 1.) * 112.);
        assert!(
            chip.left() >= cell_left && chip.right() <= cell_right,
            "the mark chip must stay inside its column's header cell: {chip:?} against {cell_left:?}..{cell_right:?}"
        );
        // The cell labels are read by their shape: the sentence around the
        // names is localized, the mark suffix is not.
        let marked = window
            .find(SharedString::from(format!(
                "route-{source_row}-{mark_column}"
            )))
            .label()
            .unwrap()
            .to_string();
        assert!(
            marked.starts_with(&source) && marked.contains(&format!("{compressor} · SC")),
            "the sidechain column's cells are named by their mark: {marked}"
        );
        let main = window
            .find(SharedString::from(format!(
                "route-{source_row}-{main_column}"
            )))
            .label()
            .unwrap()
            .to_string();
        assert!(
            main.starts_with(&source) && main.contains(&compressor) && !main.contains("SC"),
            "a single-main-input column keeps the bare node name: {main}"
        );
    });
    finish_service(runtime);
}

/// The node a port belongs to, resolved off the graph under test.
fn node_of(graph: &LogicalGraph, port: PortId) -> Option<NodeId> {
    graph
        .nodes()
        .iter()
        .find(|node| {
            node.inputs()
                .iter()
                .chain(node.outputs().iter())
                .any(|wired| wired.id() == port)
        })
        .map(|node| node.id())
}

fn has_edge(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    source: PortId,
    destination: PortId,
) -> bool {
    view.read_with(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .graph
            .edges()
            .iter()
            .any(|edge| edge.src_port() == source && edge.dst_port() == destination)
    })
}

fn edge_count(view: &Entity<StudioShell>, cx: &mut VisualTestContext) -> usize {
    view.read_with(cx, |shell, cx| {
        shell.state.read(cx).snapshot.graph.graph.edges().len()
    })
}

/// The first cell (row, column, ports) whose pair matches `choose`; row
/// order is the grid's output order, column order is `input_columns`.
fn find_cell(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    choose: impl Fn(&LogicalGraph, PortId, PortId) -> bool,
) -> (usize, usize, PortId, PortId) {
    view.read_with(cx, |shell, cx| {
        let state = shell.state.read(cx);
        let graph = &state.snapshot.graph.graph;
        let outputs: Vec<PortId> = graph
            .nodes()
            .iter()
            .flat_map(|node| node.outputs().iter().map(|port| port.id()))
            .collect();
        let inputs: Vec<PortId> = input_columns(graph)
            .iter()
            .map(|(_, _, port)| port.id())
            .collect();
        for (row, source) in outputs.iter().enumerate() {
            for (column, destination) in inputs.iter().enumerate() {
                if choose(graph, *source, *destination) {
                    return (row, column, *source, *destination);
                }
            }
        }
        panic!("the fixture has no cell matching the chosen condition");
    })
}

/// The empty pair the connect tests use: a different node, an unoccupied
/// input, matching widths, no loop — exactly what the grid may wire.
fn allowed_empty_cell(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
) -> (usize, usize, PortId, PortId) {
    find_cell(view, cx, |graph, source, destination| {
        graph
            .edges()
            .iter()
            .all(|edge| edge.dst_port() != destination)
            && node_of(graph, source) != node_of(graph, destination)
            && route_verdict(graph, source, destination) == RouteVerdict::Allowed
    })
}

fn cell_id(row: usize, column: usize) -> SharedString {
    SharedString::from(format!("route-{row}-{column}"))
}

/// Arm the pending dangerous action as if its dead zone had passed (the
/// media-clear tests' move): the arming time is data, so the boundary
/// itself already has its pure unit test.
fn age_danger(view: &Entity<StudioShell>, cx: &mut VisualTestContext) {
    view.update(cx, |shell, cx| {
        shell.inspector.update(cx, |inspector, _| {
            let armed = inspector
                .danger
                .as_mut()
                .expect("the disconnect confirmation is armed");
            armed.armed_at = Instant::now() - Duration::from_secs(1);
        });
    });
}

/// One click selects the intersection and opens the inspector; it never
/// edits topology. The double click is the only action, and a blocked pair
/// still only selects so the panel can explain it (design 22 D8's rule
/// applied to the grid).
#[gpui_kit::test]
fn a_single_click_selects_a_cell_without_connecting_it(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    open_matrix_page(&view, cx);
    add_spare_gain(&view, cx);
    let (row, column, source, destination) = allowed_empty_cell(&view, cx);
    let before = edge_count(&view, cx);
    cx.update(|window, cx| window.click(cell_id(row, column), cx));
    frame(cx);
    view.update(cx, |shell, cx| {
        assert_eq!(shell.selection.route, Some((source, destination)));
        assert!(
            shell.chrome.inspector_open,
            "selection reveals the inspector"
        );
        assert!(
            shell.inspector.read(cx).danger.is_none(),
            "a plain click asks nothing"
        );
    });
    assert_eq!(
        edge_count(&view, cx),
        before,
        "selection never edits topology"
    );
    assert!(!has_edge(&view, cx, source, destination));
    finish_service(runtime);
}

/// A double click on an empty pair the graph accepts wires it in one
/// revision; the second press is the action, the first only selects.
#[gpui_kit::test]
fn a_double_click_connects_an_empty_allowed_cell(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    open_matrix_page(&view, cx);
    add_spare_gain(&view, cx);
    let (row, column, source, destination) = allowed_empty_cell(&view, cx);
    cx.update(|window, cx| window.double_click(cell_id(row, column), cx));
    poll(&view, cx);
    assert!(
        has_edge(&view, cx, source, destination),
        "the double click wired the selected pair"
    );
    view.update(cx, |shell, cx| {
        assert_eq!(
            shell.state.read(cx).snapshot.graph.last_error,
            None,
            "the grid never submitted an edit the service had to reject"
        );
    });
    finish_service(runtime);
}

/// A self-route is drawn as forbidden, and a double click must not dispatch
/// the doomed edit — no edge, no service fault, no question.
#[gpui_kit::test]
fn a_double_click_on_a_self_route_only_selects(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    add_spare_gain(&view, cx);
    open_matrix_page(&view, cx);
    let (row, column, source, destination) = find_cell(&view, cx, |graph, source, destination| {
        node_of(graph, source) == node_of(graph, destination)
    });
    let before = edge_count(&view, cx);
    cx.update(|window, cx| window.double_click(cell_id(row, column), cx));
    frame(cx);
    view.update(cx, |shell, cx| {
        assert_eq!(shell.selection.route, Some((source, destination)));
        assert_eq!(shell.state.read(cx).snapshot.graph.last_error, None);
        assert!(shell.inspector.read(cx).danger.is_none());
    });
    assert_eq!(edge_count(&view, cx), before, "no self-route was written");
    assert!(!has_edge(&view, cx, source, destination));
    finish_service(runtime);
}

/// A width mismatch is the grid's other refused state: the double click
/// selects and the inspector names the two channel counts instead of
/// submitting a connection the service would reject.
#[gpui_kit::test]
fn a_double_click_on_a_width_mismatch_never_dispatches(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::EditGraph(GraphEdit::AddNode {
                kind: moiren_core::graph::NodeKind::Gain,
                channels: 1,
            }));
        });
        cx.notify();
    });
    poll(&view, cx);
    open_matrix_page(&view, cx);
    let (row, column, source, destination) = find_cell(&view, cx, |graph, source, destination| {
        node_of(graph, source) != node_of(graph, destination)
            && graph
                .edges()
                .iter()
                .all(|edge| edge.dst_port() != destination)
            && graph.get_port(source).unwrap().channels()
                != graph.get_port(destination).unwrap().channels()
    });
    let before = edge_count(&view, cx);
    cx.update(|window, cx| window.double_click(cell_id(row, column), cx));
    frame(cx);
    view.update(cx, |shell, cx| {
        assert_eq!(shell.selection.route, Some((source, destination)));
        assert_eq!(shell.state.read(cx).snapshot.graph.last_error, None);
    });
    assert_eq!(edge_count(&view, cx), before, "a mismatch never connects");
    assert!(!has_edge(&view, cx, source, destination));
    // The selected cell's panel explains the refusal, and its Connect
    // button is dead: pressing it changes nothing.
    settle_panels(cx);
    frame(cx);
    let reason = cx.update(|window, _| {
        window
            .find("matrix-connect-blocked")
            .label()
            .expect("the blocked reason is readable")
            .to_string()
    });
    assert!(
        reason.contains('2') && reason.contains('1'),
        "the reason names both widths: {reason}"
    );
    cx.update(|window, cx| window.click("connect-route", cx));
    poll(&view, cx);
    assert_eq!(edge_count(&view, cx), before);
    finish_service(runtime);
}

/// Disconnecting asks first: a double click on a wired cell arms the
/// in-place question and leaves the edge alone; a press past the dead zone
/// confirms and cuts it. The grid's face asks the same short question.
#[gpui_kit::test]
fn a_double_click_arms_the_disconnect_question_before_cutting(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    open_matrix_page(&view, cx);
    add_spare_gain(&view, cx);
    let (row, column, source, destination) = allowed_empty_cell(&view, cx);
    let cell = cell_id(row, column);
    cx.update(|window, cx| window.double_click(cell.clone(), cx));
    poll(&view, cx);
    assert!(has_edge(&view, cx, source, destination));
    // The locale is process-global and parallel tests switch it, so the face
    // is pinned by its identity: the label must become a different, non-empty
    // question, and the state must name this route.
    let resting = cx.update(|window, _| window.find(cell.clone()).label().unwrap().to_string());

    // Arm the question: the edge survives and the cell asks it.
    cx.update(|window, cx| window.double_click(cell.clone(), cx));
    frame(cx);
    view.update(cx, |shell, cx| {
        assert!(
            matches!(
                shell.inspector.read(cx).danger.map(|armed| armed.target),
                Some(crate::ui::inspector::DangerTarget::DisconnectRoute(s, d))
                    if s == source && d == destination
            ),
            "the wired cell arms its own route"
        );
    });
    let armed_label = cx.update(|window, _| window.find(cell.clone()).label().unwrap().to_string());
    assert!(
        !armed_label.is_empty() && armed_label != resting,
        "the armed cell wears its question instead of the value: {armed_label} vs {resting}"
    );
    assert!(
        has_edge(&view, cx, source, destination),
        "arming cuts nothing"
    );

    // A press past the dead zone confirms; exactly one disconnect happens.
    age_danger(&view, cx);
    cx.update(|window, cx| window.click(cell.clone(), cx));
    poll(&view, cx);
    assert!(!has_edge(&view, cx, source, destination));
    view.update(cx, |shell, cx| {
        assert!(
            shell.inspector.read(cx).danger.is_none(),
            "the question retires"
        );
        assert_eq!(
            shell.selection.route,
            Some((source, destination)),
            "the endpoint stays selected so the panel can offer Connect again"
        );
    });
    finish_service(runtime);
}

/// The panel's Disconnect button runs the same two-step confirmation, so
/// the grid's and the inspector's faces cannot drift apart.
#[gpui_kit::test]
fn the_inspector_disconnect_button_confirms_before_it_cuts(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    open_matrix_page(&view, cx);
    add_spare_gain(&view, cx);
    let (row, column, source, destination) = allowed_empty_cell(&view, cx);
    cx.update(|window, cx| window.double_click(cell_id(row, column), cx));
    poll(&view, cx);
    assert!(has_edge(&view, cx, source, destination));
    cx.update(|window, cx| window.click(cell_id(row, column), cx));
    settle_panels(cx);
    frame(cx);
    let resting =
        cx.update(|window, _| window.find("disconnect-route").label().unwrap().to_string());

    cx.update(|window, cx| window.click("disconnect-route", cx));
    frame(cx);
    assert!(
        has_edge(&view, cx, source, destination),
        "the first press asks"
    );
    let armed_label =
        cx.update(|window, _| window.find("disconnect-route").label().unwrap().to_string());
    assert!(
        !armed_label.is_empty() && armed_label != resting,
        "the panel's button asks the question: {armed_label} vs {resting}"
    );

    age_danger(&view, cx);
    cx.update(|window, cx| window.click("disconnect-route", cx));
    poll(&view, cx);
    assert!(!has_edge(&view, cx, source, destination));
    view.update(cx, |shell, cx| {
        assert!(shell.inspector.read(cx).danger.is_none())
    });
    finish_service(runtime);
}

/// Switching selection retires the question: it belongs to the object the
/// inspector showed when it armed, so an unrelated click cannot later
/// confirm the old one.
#[gpui_kit::test]
fn switching_selection_retires_the_armed_question(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    open_matrix_page(&view, cx);
    add_spare_gain(&view, cx);
    let (row, column, source, destination) = allowed_empty_cell(&view, cx);
    cx.update(|window, cx| window.double_click(cell_id(row, column), cx));
    poll(&view, cx);
    cx.update(|window, cx| window.double_click(cell_id(row, column), cx));
    frame(cx);
    assert!(view.read_with(cx, |shell, cx| shell.inspector.read(cx).danger.is_some()));

    // A different cell's press runs the shell sync first; the old question
    // is gone even though the edge it named still exists.
    let (other_row, other_column) = if (row, column) == (0, 0) {
        (0, 1)
    } else {
        (0, 0)
    };
    cx.update(|window, cx| window.click(cell_id(other_row, other_column), cx));
    frame(cx);
    view.update(cx, |shell, cx| {
        assert!(
            shell.inspector.read(cx).danger.is_none(),
            "a new selection retires it"
        );
    });
    assert!(has_edge(&view, cx, source, destination), "nothing was cut");
    finish_service(runtime);
}

#[gpui_kit::test]
fn matrix_header_click_selects_port_and_cell_click_flips_to_route(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    open_matrix_page(&view, cx);

    let (first_row_port, first_row_node) = view.read_with(cx, |shell, cx| {
        let port = shell.matrix.order.rows[0];
        let node = shell
            .state
            .read(cx)
            .snapshot
            .graph
            .graph
            .nodes()
            .iter()
            .find(|n| n.outputs().iter().any(|p| p.id() == port))
            .unwrap()
            .id();
        (port, node)
    });
    let row_header_id = SharedString::from(format!("matrix-row-{first_row_port:?}"));

    // Single click selects the port + owner node without opening the inspector.
    cx.update(|window, cx| window.click(row_header_id.clone(), cx));
    frame(cx);
    view.read_with(cx, |shell, _| {
        assert_eq!(shell.selection.node, Some(first_row_node));
        assert_eq!(shell.selection.port, Some(first_row_port));
        assert!(shell.selection.route.is_none());
        assert!(!shell.chrome.inspector_open);
    });

    // Second click within the double-click window opens the node inspector.
    cx.update(|window, cx| window.click(row_header_id, cx));
    settle_panels(cx);
    frame(cx);
    view.read_with(cx, |shell, _| {
        assert!(shell.chrome.inspector_open);
    });
    assert!(
        cx.update(|window, _| window.try_find("graph-inspector").is_some()),
        "holding a port/node on Matrix must show the node inspector"
    );

    // Clicking a route cell drops node & port selection and flips to the connection inspector.
    cx.update(|window, cx| window.click("route-0-0", cx));
    frame(cx);
    view.read_with(cx, |shell, _| {
        assert!(shell.selection.node.is_none());
        assert!(shell.selection.port.is_none());
        assert!(shell.selection.route.is_some());
    });
    assert!(
        cx.update(|window, _| window.try_find("matrix-inspector").is_some()),
        "holding a route on Matrix must show the connection inspector"
    );

    finish_service(runtime);
}

#[gpui_kit::test]
fn matrix_header_reorder_moves_rows_and_columns(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    open_matrix_page(&view, cx);
    add_spare_gain(&view, cx);

    let (r0, r1, c0, c1) = view.read_with(cx, |shell, _| {
        (
            shell.matrix.order.rows[0],
            shell.matrix.order.rows[1],
            shell.matrix.order.cols[0],
            shell.matrix.order.cols[1],
        )
    });
    let r0_id = SharedString::from(format!("matrix-row-{r0:?}"));
    let r1_id = SharedString::from(format!("matrix-row-{r1:?}"));
    let c0_id = SharedString::from(format!("matrix-col-{c0:?}"));
    let c1_id = SharedString::from(format!("matrix-col-{c1:?}"));

    let r0_before = cx.update(|window, _| window.find(r0_id.clone()).bounds().origin.y);
    let r1_before = cx.update(|window, _| window.find(r1_id.clone()).bounds().origin.y);
    assert!(r0_before < r1_before);

    // Drag row 0 onto row 1: order updates live while moving, before release.
    let from = cx.update(|window, _| window.find(r0_id.clone()).bounds().center());
    let to = cx.update(|window, _| window.find(r1_id.clone()).bounds().center());
    cx.simulate_mouse_down(
        from,
        gpui_kit::MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    cx.simulate_mouse_move(
        to,
        Some(gpui_kit::MouseButton::Left),
        gpui_kit::Modifiers::default(),
    );
    frame(cx);
    view.read_with(cx, |shell, _| {
        assert_eq!(
            shell.matrix.order.rows[0], r1,
            "row order must update live during drag before mouse_up"
        );
        assert_eq!(shell.matrix.order.rows[1], r0);
    });
    cx.simulate_mouse_up(
        to,
        gpui_kit::MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    settle_panels(cx);
    frame(cx);
    view.read_with(cx, |shell, _| {
        assert_eq!(shell.matrix.order.rows[0], r1);
        assert_eq!(shell.matrix.order.rows[1], r0);
    });
    let r0_after = cx.update(|window, _| window.find(r0_id).bounds().origin.y);
    let r1_after = cx.update(|window, _| window.find(r1_id).bounds().origin.y);
    assert!(
        r1_after < r0_after,
        "row spring must settle r1 above r0 ({r1_after:?} vs {r0_after:?})"
    );

    // Drag col 0 onto col 1: order updates live while moving, before release.
    let from = cx.update(|window, _| window.find(c0_id.clone()).bounds().center());
    let to = cx.update(|window, _| window.find(c1_id.clone()).bounds().center());
    cx.simulate_mouse_down(
        from,
        gpui_kit::MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    cx.simulate_mouse_move(
        to,
        Some(gpui_kit::MouseButton::Left),
        gpui_kit::Modifiers::default(),
    );
    frame(cx);
    view.read_with(cx, |shell, _| {
        assert_eq!(
            shell.matrix.order.cols[0], c1,
            "column order must update live during drag before mouse_up"
        );
        assert_eq!(shell.matrix.order.cols[1], c0);
    });
    cx.simulate_mouse_up(
        to,
        gpui_kit::MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    settle_panels(cx);
    frame(cx);
    view.read_with(cx, |shell, _| {
        assert_eq!(shell.matrix.order.cols[0], c1);
        assert_eq!(shell.matrix.order.cols[1], c0);
    });

    finish_service(runtime);
}

#[gpui_kit::test]
fn matrix_blank_click_and_escape_clear_selection(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    open_matrix_page(&view, cx);

    let first_row_port = view.read_with(cx, |shell, _| shell.matrix.order.rows[0]);
    let row_header_id = SharedString::from(format!("matrix-row-{first_row_port:?}"));

    // Select a port header, then click empty space in the page footer/margin to clear.
    cx.update(|window, cx| window.click(row_header_id, cx));
    frame(cx);
    view.read_with(cx, |shell, _| {
        assert!(shell.selection.has_any());
    });
    let blank_point = cx.update(|window, _| {
        let bounds = window.find("matrix-page").bounds();
        point(
            bounds.origin.x + bounds.size.width - px(20.),
            bounds.origin.y + bounds.size.height - px(10.),
        )
    });
    cx.simulate_mouse_down(
        blank_point,
        gpui_kit::MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    cx.simulate_mouse_up(
        blank_point,
        gpui_kit::MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    frame(cx);
    view.read_with(cx, |shell, _| {
        assert!(
            !shell.selection.has_any(),
            "clicking empty space on Matrix must clear port selection"
        );
    });

    // Select a route cell, then press Escape to clear.
    cx.update(|window, cx| window.click("route-0-0", cx));
    frame(cx);
    view.read_with(cx, |shell, _| {
        assert!(shell.selection.route.is_some());
    });
    cx.simulate_keystrokes("escape");
    frame(cx);
    view.read_with(cx, |shell, _| {
        assert!(
            !shell.selection.has_any(),
            "pressing Escape on Matrix must clear route selection"
        );
    });

    finish_service(runtime);
}

#[gpui_kit::test]
fn clicking_the_active_tap_segment_does_not_dispatch_an_edit(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    open_matrix_page(&view, cx);

    // Find an existing route in the default session.
    let (src, dst, tap) = view.read_with(cx, |shell, cx| {
        let edge = &shell.state.read(cx).snapshot.graph.graph.edges()[0];
        (edge.src_port(), edge.dst_port(), edge.params().tap)
    });
    view.update(cx, |shell, cx| {
        shell.selection.select_route(Some((src, dst)));
        shell.open_inspector();
        cx.notify();
    });
    settle_panels(cx);
    frame(cx);

    let (same, other) = match tap {
        moiren_core::graph::SendTap::PreFader => ("route-tap-0", "route-tap-1"),
        moiren_core::graph::SendTap::PostFader => ("route-tap-1", "route-tap-0"),
    };
    let before = view.read_with(cx, |shell, cx| {
        (
            shell.state.read(cx).snapshot.consumed_request_id,
            shell.state.read(cx).pending_request,
        )
    });
    cx.update(|window, cx| window.click(same, cx));
    frame(cx);
    let after_same = view.read_with(cx, |shell, cx| {
        (
            shell.state.read(cx).snapshot.consumed_request_id,
            shell.state.read(cx).pending_request,
        )
    });
    assert_eq!(
        after_same, before,
        "re-clicking the active tap segment must not dispatch a redundant edit"
    );

    cx.update(|window, cx| window.click(other, cx));
    poll(&view, cx);
    let new_tap = view.read_with(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .graph
            .edges()
            .iter()
            .find(|edge| edge.src_port() == src && edge.dst_port() == dst)
            .expect("selected route exists")
            .params()
            .tap
    });
    assert_ne!(new_tap, tap, "clicking the other tap segment must apply");

    finish_service(runtime);
}
