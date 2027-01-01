//! Direct port connections of the same LogicalGraph used by Graph and Mixer.
//!
//! The page renders uncached, on purpose: the grid scrolls natively, and a
//! cache keyed on the scroll offset (the old design) both rebuilt every cell
//! on every wheel step and skewed the frozen headers against the body — the
//! headers read the offset at render, the body clamps it at prepaint, so an
//! overscroll showed the header overshoot then snap back while the grid
//! never followed. Without the cache the body moves at prepaint and the
//! headers read the clamped offset instead.
use moiren_i18n::t;

use super::*;
use crate::ui::ports::{InputMark, input_mark, main_input_count, main_input_index};
use crate::ui::presentation::db_text;
use crate::ui::widgets::overlay_scrollbar::{clamped_offset, notify_owner, scroll_region};
use controls::*;
use gpui_kit::base::ScrollbarAxis;
use moiren_core::graph::{LogicalGraph, Node, Port, PortId, PortKind};

mod connection;
mod model;
#[cfg(test)]
use connection::find_route;
pub(crate) use connection::{inspector, press_cell};
use model::{ActiveDrag, DragAxis};

/// Panel-grade motion for resting/displaced rows and columns: quick with a
/// slight damped overshoot and no wobble, matching the sidebar panels.
const MATRIX_SPRING: SpringConfig = SpringConfig::new(320., 30., 1.);
/// Critically damped, tight spring used while a row or column tracks the
/// pointer directly so it feels 1:1 under the cursor and hands off seamlessly
/// to [`MATRIX_SPRING`] with its live position and velocity on release.
const DRAG_SPRING: SpringConfig = SpringConfig::new(2500., 100., 1.);
const COLUMN_WIDTH: f32 = 112.;
const ROW_HEADER_WIDTH: f32 = 156.;

/// The Matrix page's shell-owned state (design 20 §4): the grid's scroll
/// handle, the session row/column presentation order, and any active live
/// header drag.
pub(crate) struct MatrixPageState {
    pub(crate) scroll: ScrollHandle,
    pub(crate) order: model::MatrixOrder,
    drag: Option<ActiveDrag>,
    pub(crate) focus: FocusHandle,
}

impl MatrixPageState {
    pub(crate) fn new(focus: FocusHandle) -> Self {
        Self {
            scroll: ScrollHandle::default(),
            order: model::MatrixOrder::default(),
            drag: None,
            focus,
        }
    }

    pub(crate) fn clear(&mut self) {
        self.order.clear();
        self.drag = None;
    }

    pub(crate) fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub(crate) fn cancel_drag(&mut self) -> bool {
        self.drag.take().is_some()
    }
}

impl StudioShell {
    /// Reconciles the matrix row/column presentation order with the graph:
    /// dropped ports fall out and new ports append in graph order. Gated on
    /// the candidate revision like the mixer's sync.
    pub(crate) fn sync_matrix_presentation(&mut self, cx: &mut Context<Self>) {
        let revision = self.state.read(cx).snapshot.graph.candidate_revision;
        if self.matrix.order.is_synced(revision) {
            return;
        }
        let snapshot = self.state.read(cx).snapshot.graph.clone();
        let graph = &snapshot.graph;
        let live_rows: Vec<PortId> = graph
            .nodes()
            .iter()
            .flat_map(|node| node.outputs().iter().map(|port| port.id()))
            .collect();
        let live_cols: Vec<PortId> = input_columns(graph)
            .into_iter()
            .map(|(_, _, port)| port.id())
            .collect();
        self.matrix
            .order
            .reconcile(revision, &live_rows, &live_cols);
        if let Some(drag) = self.matrix.drag
            && !self.matrix.order.contains(drag.axis, drag.port)
        {
            self.matrix.drag = None;
        }
    }
}

struct HeaderSpec {
    axis: DragAxis,
    slot_index: usize,
    pitch: f32,
    selected: bool,
    dragging: bool,
    node_id: moiren_core::graph::NodeId,
    port_id: PortId,
}

/// Shared interactive chrome for matrix row and column headers: port selection
/// on click, double-click-to-open-inspector, and direct pointer drag-reorder
/// without a detached ghost chip.
fn header_cell(id: SharedString, spec: HeaderSpec, this: Entity<StudioShell>) -> Stateful<Div> {
    let base = div()
        .id(id)
        .relative()
        .size_full()
        .flex()
        .items_center()
        .px(px(theme::SPACE_2))
        .bg(if spec.dragging {
            theme::surface::INTERACTIVE
        } else if spec.selected {
            theme::soft(theme::accent::DEFAULT)
        } else {
            theme::surface::RAISED
        })
        .when(!spec.dragging && !spec.selected, |el| {
            el.hover(|s| s.bg(theme::surface::HOVER))
        })
        .when(spec.dragging, |el| el.cursor_grabbing().shadow_md())
        .when(!spec.dragging, |el| el.cursor_grab());
    // Keep border thickness constant across rest/selected/dragging so the
    // header label never shifts by 1-2px; draw the selection/drag accent as an
    // inset overlay bar instead of repurposing the hairline divider border.
    let border_color = if spec.dragging {
        theme::border::STRONG
    } else {
        theme::border::HAIRLINE
    };
    let styled = match spec.axis {
        DragAxis::Column => base.border_r_1().border_b_1().border_color(border_color),
        DragAxis::Row => base.border_b_1().border_r_1().border_color(border_color),
    }
    .when(spec.selected || spec.dragging, |el| {
        el.child(match spec.axis {
            DragAxis::Column => div()
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .h(px(theme::ACCENT_BAR_W))
                .bg(theme::accent::DEFAULT),
            DragAxis::Row => div()
                .absolute()
                .top_0()
                .bottom_0()
                .left_0()
                .w(px(theme::ACCENT_BAR_W))
                .bg(theme::accent::DEFAULT),
        })
    });
    styled.on_mouse_down(MouseButton::Left, move |event, window, cx| {
        cx.stop_propagation();
        let press_pos = match spec.axis {
            DragAxis::Row => f32::from(event.position.y),
            DragAxis::Column => f32::from(event.position.x),
        };
        this.update(cx, |s, cx| {
            window.focus(&s.matrix.focus, cx);
            s.matrix.drag = Some(ActiveDrag::start(
                spec.axis,
                spec.port_id,
                spec.node_id,
                press_pos,
                spec.slot_index,
                spec.pitch,
            ));
        });
    })
}

#[cfg(test)]
mod sidechain_tests;
#[cfg(all(test, feature = "gpui-test"))]
mod tests;

pub(crate) fn page(shell: &StudioShell, cx: &Context<StudioShell>) -> AnyElement {
    let state = shell.state.read(cx);
    let snapshot = &state.snapshot.graph;
    let graph = &snapshot.graph;
    let plugins = &state.snapshot.plugins;
    let by_output: std::collections::HashMap<PortId, (&Node, usize, &Port)> = graph
        .nodes()
        .iter()
        .flat_map(|n| {
            n.outputs()
                .iter()
                .enumerate()
                .map(move |(i, p)| (p.id(), (n, i, p)))
        })
        .collect();
    let by_input: std::collections::HashMap<PortId, (&Node, usize, &Port)> = input_columns(graph)
        .into_iter()
        .map(|entry| (entry.2.id(), entry))
        .collect();
    let outputs: Vec<(&Node, usize, &Port)> = shell
        .matrix
        .order
        .rows
        .iter()
        .filter_map(|port| by_output.get(port).copied())
        .collect();
    let inputs: Vec<(&Node, usize, &Port)> = shell
        .matrix
        .order
        .cols
        .iter()
        .filter_map(|port| by_input.get(port).copied())
        .collect();
    // One classification per input column (design 27 R-8): the header
    // caption, the mark chip and the cell labels all read it.
    let marks: Vec<InputMark> = inputs
        .iter()
        .map(|(node, _, port)| input_mark(snapshot, plugins, node.id(), port.id()))
        .collect();
    // A column's name beyond the node's own name, computed once per column:
    // every cell in the column reads the same suffix.
    let suffixes: Vec<Option<String>> = inputs
        .iter()
        .zip(&marks)
        .map(|((node, _, port), mark)| input_suffix(node, port.id(), *mark))
        .collect();
    let row_height = 48.;
    let width = inputs.len() as f32 * COLUMN_WIDTH;
    let height = outputs.len() as f32 * row_height;
    // The headers read the clamped offset: the scroll container clamps at its
    // prepaint — after this render — so an unclamped read would push a header
    // past the scroll edge and leave it snapping back while the grid never
    // followed (the rebound the clamped read exists to kill). A wheel event
    // that lands mid-frame can still skew the pair for one frame; the body
    // always wins the next notification.
    let offset = clamped_offset(&shell.matrix.scroll, size(px(width), px(height)));
    let name = |id| {
        snapshot
            .node(id)
            .map(|n| n.label.clone())
            .unwrap_or_default()
    };
    let this = cx.entity();
    let selected_port = shell.selection.port;
    let active_drag = shell.matrix.drag;
    let mut column_header = div()
        .id("matrix-column-header-strip")
        .gpui_test_observe()
        .absolute()
        .left(offset.x)
        .w(px(width))
        .h(px(row_height));
    let mut dragged_col_header = None;
    for (column, (node, i, port)) in inputs.iter().enumerate() {
        let mark = marks[column];
        let port_id = port.id();
        let node_id = node.id();
        let caption = input_column_label(&name(node_id), mark, *i);
        let dragging = active_drag.is_some_and(|d| d.is_dragging(DragAxis::Column, port_id));
        let (spring, target_x) = match active_drag.filter(|_| dragging) {
            Some(drag) => (DRAG_SPRING, drag.visual_pos(inputs.len())),
            None => (MATRIX_SPRING, column as f32 * COLUMN_WIDTH),
        };
        let item = div()
            .absolute()
            .top_0()
            .w(px(COLUMN_WIDTH))
            .h_full()
            .with_spring(
                SharedString::from(format!("matrix-col-spring-{port_id:?}")),
                SpringAnimation::new(spring).to(target_x),
                |cell, x| cell.left(px(x)),
            )
            .child(
                header_cell(
                    SharedString::from(format!("matrix-col-{port_id:?}")),
                    HeaderSpec {
                        axis: DragAxis::Column,
                        slot_index: column,
                        pitch: COLUMN_WIDTH,
                        selected: selected_port == Some(port_id),
                        dragging,
                        node_id,
                        port_id,
                    },
                    this.clone(),
                )
                // Design 21 §2: header cells carry user node labels —
                // ellipsized inside the fixed cell, never past it. A
                // sidechain-kind column's mark rides beside the name as a
                // chip that never truncates (design 27 R-8): the name's
                // label eats the shrink first, so a long name drops
                // letters, not the SC/AUX term.
                .child(label(caption).min_w_0().truncate())
                .when_some(mark.term(), |cell, term| {
                    cell.child(
                        div()
                            .id(SharedString::from(format!(
                                "matrix-col-{}-{column}",
                                term.to_lowercase()
                            )))
                            .flex_none()
                            .ml(px(theme::SPACE_1))
                            .flex()
                            .items_center()
                            // Mono/Metric Small at the 10 px floor (audit 03
                            // §3.3); the 96 px column holds `AUX` with room.
                            .text_role(theme::TextRole::MetricXs)
                            .text_color(theme::fg::MUTED)
                            .child(term)
                            .gpui_test_observe(),
                    )
                })
                .gpui_test_observe(),
            );
        if dragging {
            dragged_col_header = Some(item);
        } else {
            column_header = column_header.child(item);
        }
    }
    if let Some(item) = dragged_col_header {
        column_header = column_header.child(item);
    }

    let mut row_header = div()
        .id("matrix-row-header-strip")
        .gpui_test_observe()
        .absolute()
        .top(offset.y)
        .w(px(ROW_HEADER_WIDTH))
        .h(px(height));
    let mut dragged_row_header = None;
    for (ri, (node, i, port)) in outputs.iter().enumerate() {
        let port_id = port.id();
        let node_id = node.id();
        let caption = t!(
            "%{name} / out %{index}",
            name = name(node_id),
            index = i + 1
        )
        .to_string();
        let dragging = active_drag.is_some_and(|d| d.is_dragging(DragAxis::Row, port_id));
        let (spring, target_y) = match active_drag.filter(|_| dragging) {
            Some(drag) => (DRAG_SPRING, drag.visual_pos(outputs.len())),
            None => (MATRIX_SPRING, ri as f32 * row_height),
        };
        let item = div()
            .absolute()
            .left_0()
            .w(px(ROW_HEADER_WIDTH))
            .h(px(row_height))
            .with_spring(
                SharedString::from(format!("matrix-row-spring-{port_id:?}")),
                SpringAnimation::new(spring).to(target_y),
                |cell, y| cell.top(px(y)),
            )
            .child(
                header_cell(
                    SharedString::from(format!("matrix-row-{port_id:?}")),
                    HeaderSpec {
                        axis: DragAxis::Row,
                        slot_index: ri,
                        pitch: row_height,
                        selected: selected_port == Some(port_id),
                        dragging,
                        node_id,
                        port_id,
                    },
                    this.clone(),
                )
                // Design 21 §2: header cells carry user node labels —
                // ellipsized inside the fixed cell, never past it.
                .child(label(caption).min_w_0().truncate())
                .gpui_test_observe(),
            );
        if dragging {
            dragged_row_header = Some(item);
        } else {
            row_header = row_header.child(item);
        }
    }
    if let Some(item) = dragged_row_header {
        row_header = row_header.child(item);
    }

    let mut grid = div().relative().w(px(width)).h(px(height));
    // One port-pair lookup for the whole grid instead of an edge scan per
    // cell; `edges()` order is stable for the lifetime of this render.
    let route_index: std::collections::HashMap<(PortId, PortId), usize> = graph
        .edges()
        .iter()
        .enumerate()
        .map(|(index, edge)| ((edge.src_port(), edge.dst_port()), index))
        .collect();
    // One clock read and one arming check for the whole grid: the cell face
    // asks whether this exact route is the armed one, not `Instant::now` per
    // cell.
    let armed_route = shell
        .inspector
        .read(cx)
        .danger
        .filter(|armed| !armed.expired(std::time::Instant::now()))
        .and_then(|armed| match armed.target {
            crate::ui::inspector::DangerTarget::DisconnectRoute(source, destination) => {
                Some((source, destination))
            }
            crate::ui::inspector::DangerTarget::DeleteNode(_) => None,
        });
    let mut dragged_grid_row = None;
    for (ri, (source, _, out)) in outputs.iter().enumerate() {
        let src = out.id();
        let row_dragging = active_drag.is_some_and(|d| d.is_dragging(DragAxis::Row, src));
        let (row_spring, target_y) = match active_drag.filter(|_| row_dragging) {
            Some(drag) => (DRAG_SPRING, drag.visual_pos(outputs.len())),
            None => (MATRIX_SPRING, ri as f32 * row_height),
        };
        let mut row = div()
            .absolute()
            .left_0()
            .w(px(width))
            .h(px(row_height))
            .when(row_dragging, |r| r.shadow_sm())
            .with_spring(
                SharedString::from(format!("matrix-grid-row-{src:?}")),
                SpringAnimation::new(row_spring).to(target_y),
                |row, y| row.top(px(y)),
            );
        let mut dragged_grid_cell = None;
        for (ci, (destination, _, input)) in inputs.iter().enumerate() {
            let dst = input.id();
            let col_dragging = active_drag.is_some_and(|d| d.is_dragging(DragAxis::Column, dst));
            let (col_spring, target_x) = match active_drag.filter(|_| col_dragging) {
                Some(drag) => (DRAG_SPRING, drag.visual_pos(inputs.len())),
                None => (MATRIX_SPRING, ci as f32 * COLUMN_WIDTH),
            };
            let edge = route_index
                .get(&(src, dst))
                .and_then(|index| graph.edges().get(*index));
            let selected = shell.selection.route == Some((src, dst));
            let forbidden = source.id() == destination.id();
            // The armed disconnect question sits on the cell itself (design
            // 28 R-10's two-step face): the dB value gives way to the short
            // question until the press confirms or patience restores it.
            let armed = armed_route == Some((src, dst));
            let value = if armed {
                t!("Disconnect?").to_string()
            } else {
                edge.map(|e| {
                    if e.params().mute {
                        t!("Muted").into()
                    } else {
                        db_text(e.params().gain)
                    }
                })
                .unwrap_or_else(|| if forbidden { "×".into() } else { "—".into() })
            };
            let this = cx.entity();
            // The column's name beyond the node's own name, precomputed per
            // column: " · SC" or " · AUX" on a sidechain-kind column, " ·
            // input N" on a multi-main-input node's columns — otherwise a
            // screen reader cannot tell the columns of one node apart.
            let destination_name = match &suffixes[ci] {
                Some(suffix) => format!("{}{suffix}", name(destination.id())),
                None => name(destination.id()),
            };
            let cell = div()
                .absolute()
                .top_0()
                .w(px(COLUMN_WIDTH))
                .h(px(row_height))
                .with_spring(
                    SharedString::from(format!("matrix-grid-cell-{src:?}-{dst:?}")),
                    SpringAnimation::new(col_spring).to(target_x),
                    |cell, x| cell.left(px(x)),
                )
                .child(
                    base::Button::new(SharedString::from(format!("route-{ri}-{ci}")))
                        .accessibility_label(
                            t!(
                                "%{source} to %{destination}: %{value}",
                                source = name(source.id()),
                                destination = destination_name,
                                value = value
                            )
                            .to_string(),
                        )
                        .w(px(COLUMN_WIDTH))
                        .h(px(row_height))
                        .rounded_none()
                        .border_0()
                        .bg(if armed {
                            theme::status::WARNING
                        } else if selected {
                            theme::soft(theme::border::FOCUS)
                        } else if edge.is_some() {
                            theme::surface::RAISED
                        } else if ri % 2 == 0 {
                            theme::surface::PANEL
                        } else {
                            theme::surface::CANVAS
                        })
                        .text_role(if armed {
                            theme::TextRole::LabelStrong
                        } else if edge.is_some_and(|e| e.params().mute) {
                            theme::TextRole::Label
                        } else {
                            theme::TextRole::Metric
                        })
                        .text_color(if armed {
                            theme::fg::ON_WARNING
                        } else if edge.is_some() {
                            theme::signal::ACTIVE
                        } else if forbidden {
                            theme::state::UNAVAILABLE
                        } else {
                            theme::fg::MUTED
                        })
                        // Design 21 §2: cell values (localized "Muted", dB
                        // readouts) ellipsize inside the fixed cell instead of
                        // spilling into neighbors.
                        .child(div().min_w_0().truncate().child(value))
                        .on_click(move |event, _, cx| {
                            cx.stop_propagation();
                            // A double click is exactly two presses: the first
                            // selects, the second connects or arms the
                            // disconnect question — never a third action, and a
                            // blocked pair only selects (the inspector explains
                            // why). The armed cell's next single press confirms.
                            let double = event.click_count() == 2;
                            this.update(cx, |s, cx| {
                                press_cell(s, src, dst, double, cx);
                            })
                        }),
                );
            if col_dragging {
                dragged_grid_cell = Some(cell);
            } else {
                row = row.child(cell);
            }
        }
        if let Some(cell) = dragged_grid_cell {
            row = row.child(cell);
        }
        if row_dragging {
            dragged_grid_row = Some(row);
        } else {
            grid = grid.child(row);
        }
    }
    if let Some(row) = dragged_grid_row {
        grid = grid.child(row);
    }
    let this = cx.entity();
    div()
        .id("matrix-page")
        .track_focus(&shell.matrix.focus)
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .overflow_hidden()
        .when(active_drag.is_some_and(|d| d.moved), |el| {
            el.cursor_grabbing()
        })
        .on_mouse_move({
            let this = this.clone();
            move |event, _, cx| {
                this.update(cx, |s, cx| {
                    let Some(mut drag) = s.matrix.drag else {
                        return;
                    };
                    if event.pressed_button != Some(MouseButton::Left) {
                        s.matrix.drag = None;
                        cx.notify();
                        return;
                    }
                    let pos = match drag.axis {
                        DragAxis::Row => f32::from(event.position.y),
                        DragAxis::Column => f32::from(event.position.x),
                    };
                    let changed = drag.update(pos, s.matrix.order.slice_mut(drag.axis));
                    s.matrix.drag = Some(drag);
                    if changed {
                        cx.notify();
                    }
                });
            }
        })
        .on_mouse_up(MouseButton::Left, {
            let this = this.clone();
            move |_, _, cx| {
                this.update(cx, |s, cx| {
                    let Some(drag) = s.matrix.drag.take() else {
                        return;
                    };
                    if !drag.moved {
                        s.selection.select_port(drag.node, drag.port);
                        if s.element_double_clicked(StudioShell::element_key(
                            "matrix-port",
                            drag.port,
                        )) {
                            s.open_inspector();
                        }
                    }
                    cx.notify();
                });
            }
        })
        .on_mouse_up_out(MouseButton::Left, {
            let this = this.clone();
            move |_, _, cx| {
                this.update(cx, |s, cx| {
                    if s.matrix.drag.take().is_some() {
                        cx.notify();
                    }
                });
            }
        })
        .on_click({
            let this = this.clone();
            move |_, window, cx| {
                this.update(cx, |s, cx| {
                    window.focus(&s.matrix.focus, cx);
                    if s.selection.has_any() {
                        s.clear_canvas_selection();
                        cx.notify();
                    }
                });
            }
        })
        .child(
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .gap(px(theme::SPACE_3))
                .p(px(theme::SPACE_3))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .rounded(px(theme::RADIUS_MD))
                        .border_1()
                        .border_color(theme::border::DEFAULT)
                        .overflow_hidden()
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .h(px(row_height))
                                .child(
                                    div()
                                        .w(px(ROW_HEADER_WIDTH))
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .px(px(theme::SPACE_2))
                                        .bg(theme::surface::RAISED)
                                        .border_r_1()
                                        .border_b_1()
                                        .border_color(theme::border::HAIRLINE)
                                        .child(label(t!("Outputs → Inputs"))),
                                )
                                .child(
                                    div()
                                        .id("matrix-column-header")
                                        .relative()
                                        .flex_1()
                                        .overflow_hidden()
                                        .child(column_header)
                                        .gpui_test_observe(),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_1()
                                .min_h_0()
                                .child(
                                    div()
                                        .id("matrix-row-header")
                                        .relative()
                                        .w(px(ROW_HEADER_WIDTH))
                                        .flex_none()
                                        .overflow_hidden()
                                        .child(row_header)
                                        .gpui_test_observe(),
                                )
                                .child(
                                    scroll_region(
                                        "scrollbar-matrix-grid",
                                        &shell.matrix.scroll,
                                        ScrollbarAxis::Both,
                                        div()
                                            .id("matrix-grid")
                                            .w_full()
                                            .h_full()
                                            .overflow_scroll()
                                            .track_scroll(&shell.matrix.scroll)
                                            .restrict_scroll_to_axis()
                                            .on_scroll_wheel(notify_owner(this))
                                            .child(grid)
                                            .gpui_test_observe(),
                                    )
                                    .flex_1()
                                    .min_w_0(),
                                ),
                        )
                        .child(div().flex_none().p(px(theme::SPACE_3)).child(label(t!(
                            "%{outputs} output ports · %{inputs} input ports · %{connections} direct connections",
                            outputs = outputs.len(),
                            inputs = inputs.len(),
                            connections = graph.edges().len()
                        )))),
                ),
        )
        .gpui_test_observe()
        .into_any_element()
}

/// The grid's input columns: every node's inputs in port order, enumerated
/// per node. The index is the position among the node's main inputs — the
/// column header's "in N" counts main inputs only — and is 0 for a
/// sidechain-kind column, whose header keeps the node's name alone, its
/// mark riding beside it as a chip (design 27).
fn input_columns(graph: &LogicalGraph) -> Vec<(&Node, usize, &Port)> {
    let mut columns = Vec::new();
    for node in graph.nodes() {
        let mut main_index = 0;
        for port in node.inputs() {
            // Only a main input carries its position among the main
            // inputs; a sidechain column has none and reads as 0.
            let index = if port.kind() == PortKind::Main {
                let index = main_index;
                main_index += 1;
                index
            } else {
                0
            };
            columns.push((node, index, port));
        }
    }
    columns
}

/// One input column's header text (design 27): a main input keeps the
/// numbered "name / in N" caption; a sidechain-kind input carries the
/// node's name alone — its mark rides beside the name as a chip that
/// never truncates.
fn input_column_label(name: &str, mark: InputMark, main_index: usize) -> String {
    match mark {
        InputMark::Main => {
            t!("%{name} / in %{index}", name = name, index = main_index + 1).to_string()
        }
        InputMark::Sidechain | InputMark::Aux => name.to_owned(),
    }
}

/// What names an input port beyond its node's own name (design 27): the
/// mark of a sidechain-kind input, the "input N" position of a main input
/// on a multi-main-input node, nothing otherwise. Route names and cell
/// labels share it, so a column reads the same in the connection
/// inspector and to a screen reader.
fn input_suffix(node: &Node, port: PortId, mark: InputMark) -> Option<String> {
    match mark {
        InputMark::Sidechain | InputMark::Aux => mark
            .term()
            .map(|term| t!(" · %{mark}", mark = term).to_string()),
        // A main input is named by its position only where there are several.
        InputMark::Main if main_input_count(node) > 1 => main_input_index(node, port)
            .map(|index| t!(" · input %{index}", index = index + 1).to_string()),
        InputMark::Main => None,
    }
}
