//! Matrix page scroll tests. The page renders uncached (the scroll offset is
//! no longer a cache key: a scroll-coupled cache rebuilt every cell per wheel
//! step and let the frozen headers overshoot the clamp edge while the grid
//! never followed), so these pin the header/body scroll contract instead:
//! headers sit exactly on the offset the body applies — mid-range and at the
//! clamp edges — and density changes still land on a plain shell
//! notification.

use std::time::Duration;

use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    Entity, ScrollDelta, SharedString, TestAppContext, VisualTestContext, point, px, size,
};

use super::{Page, WorkspaceView, input_columns};
use crate::service::{AppRequest, GraphEdit};
use crate::ui::shell::StudioShell;
use crate::ui::shell::test_harness::{finish_service, settle_panels, test_shell, wait_until};
use crate::ui::widgets::actions::Density;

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

fn route_cell_height(cx: &mut VisualTestContext) -> f32 {
    cx.update(|window, _| f32::from(window.find("route-0-0").bounds().size.height))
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

/// Opens the Matrix page on a settled shell. Density is loaded from the
/// developer's real preferences at shell construction, so the baseline is
/// pinned explicitly.
fn open_matrix_page(view: &Entity<StudioShell>, cx: &mut VisualTestContext) {
    view.update(cx, |shell, cx| {
        shell.presentation.workspace = WorkspaceView::Page(Page::Matrix);
        shell.chrome.inspector_open = false;
        shell.preferences.values.density = crate::project::UiDensity::Comfortable;
        shell.chrome.density = Density::Comfortable;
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
            shell.state.read(cx).snapshot.graph.graph.nodes().len() == 20
        })
    });
    frame(cx);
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

/// The settings transaction applies a new density with a plain shell
/// notification (settings/transaction.rs); an idle session has no publishes
/// to paper over a key that missed the input, so the row height must follow
/// on that notification alone and hold across density-neutral frames.
#[gpui_kit::test]
fn matrix_rows_follow_density_on_a_plain_notification(cx: &mut TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    cx.simulate_resize(size(px(1440.), px(900.)));
    open_matrix_page(&view, cx);
    let comfortable = route_cell_height(cx);
    // Mirrors the settings transaction: preferences.density and the theme
    // density move together.
    view.update(cx, |shell, cx| {
        shell.preferences.values.density = crate::project::UiDensity::Compact;
        shell.chrome.density = Density::Compact;
        cx.notify();
    });
    frame(cx);
    let compact = route_cell_height(cx);
    assert!(
        compact < comfortable,
        "compact rows must repaint shorter ({compact} vs {comfortable})"
    );
    frame(cx);
    assert_eq!(
        route_cell_height(cx),
        compact,
        "a density-neutral frame must keep the compact rows"
    );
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
