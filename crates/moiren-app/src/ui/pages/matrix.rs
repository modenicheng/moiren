//! Direct port connections of the same LogicalGraph used by Graph and Mixer.
//!
//! The page renders uncached, on purpose: the grid scrolls natively, and a
//! cache keyed on the scroll offset (the old design) both rebuilt every cell
//! on every wheel step and skewed the frozen headers against the body — the
//! headers read the offset at render, the body clamps it at prepaint, so an
//! overscroll showed the header overshoot then snap back while the grid
//! never followed. Without the cache the body moves at prepaint and the
//! headers read the clamped offset instead.
use rust_i18n::t;

use super::inspector_dials::{Dial, dial_bank};
use super::*;
use crate::service::GraphEdit;
use crate::ui::ports::{main_input_count, main_input_index};
use crate::ui::presentation::db_text;
use crate::ui::widgets::overlay_scrollbar::{clamped_offset, notify_owner, scroll_region};
use controls::*;
use gpui_kit::base::ScrollbarAxis;
use moiren_core::graph::{LogicalGraph, Node, NodeId, Port, PortId, PortKind, SendParams};

/// The Matrix page's shell-owned state (design 20 §4): today only the
/// grid's scroll handle; gesture and selection state join their groups in
/// later PRs as the domain grows.
#[derive(Default)]
pub(crate) struct MatrixPageState {
    pub(crate) scroll: ScrollHandle,
}

#[cfg(test)]
mod sidechain_tests;
#[cfg(all(test, feature = "gpui-test"))]
mod tests;

pub(crate) fn page(shell: &StudioShell, cx: &Context<StudioShell>) -> AnyElement {
    let state = shell.state.read(cx);
    let snapshot = &state.snapshot.graph;
    let graph = &snapshot.graph;
    let outputs: Vec<_> = graph
        .nodes()
        .iter()
        .flat_map(|n| n.outputs().iter().enumerate().map(move |(i, p)| (n, i, p)))
        .collect();
    let inputs = input_columns(graph);
    let row_height = if shell.chrome.density == Density::Compact {
        36.
    } else {
        48.
    };
    let width = inputs.len() as f32 * 112.;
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
    let mut column_header = div()
        .id("matrix-column-header-strip")
        .gpui_test_observe()
        .absolute()
        .left(offset.x)
        .flex()
        .w(px(width))
        .h(px(row_height));
    for (node, i, port) in &inputs {
        column_header = column_header.child(
            div()
                .flex_none()
                .w(px(112.))
                .h_full()
                .p(px(theme::SPACE_2))
                .bg(theme::controls::RAISED)
                // Design 21 §2: header cells carry user node labels —
                // ellipsized inside the fixed cell, never past it.
                .child(
                    label(input_column_label(&name(node.id()), port.kind(), *i))
                        .min_w_0()
                        .truncate(),
                ),
        );
    }
    let mut row_header = div()
        .id("matrix-row-header-strip")
        .gpui_test_observe()
        .absolute()
        .top(offset.y)
        .flex()
        .flex_col()
        .w(px(156.))
        .h(px(height));
    for (node, i, _) in &outputs {
        row_header = row_header.child(
            div()
                .flex_none()
                .h(px(row_height))
                .p(px(theme::SPACE_2))
                .bg(theme::controls::RAISED)
                // Design 21 §2: header cells carry user node labels —
                // ellipsized inside the fixed cell, never past it.
                .child(
                    label(t!(
                        "%{name} / out %{index}",
                        name = name(node.id()),
                        index = i + 1
                    ))
                    .min_w_0()
                    .truncate(),
                ),
        );
    }
    let mut grid = div().flex().flex_col().w(px(width)).h(px(height));
    // One port-pair lookup for the whole grid instead of an edge scan per
    // cell; `edges()` order is stable for the lifetime of this render.
    let route_index: std::collections::HashMap<(PortId, PortId), usize> = graph
        .edges()
        .iter()
        .enumerate()
        .map(|(index, edge)| ((edge.src_port(), edge.dst_port()), index))
        .collect();
    for (ri, (source, _, out)) in outputs.iter().enumerate() {
        let mut row = div().flex().flex_none().h(px(row_height));
        for (ci, (destination, _, input)) in inputs.iter().enumerate() {
            let src = out.id();
            let dst = input.id();
            let edge = route_index
                .get(&(src, dst))
                .and_then(|index| graph.edges().get(*index));
            let selected = shell.selection.route == Some((src, dst));
            let forbidden = source.id() == destination.id();
            let value = edge
                .map(|e| {
                    if e.params().mute {
                        t!("Muted").into()
                    } else {
                        db_text(e.params().gain)
                    }
                })
                .unwrap_or_else(|| if forbidden { "×".into() } else { "—".into() });
            let this = cx.entity();
            row = row.child(
                base::Button::new(SharedString::from(format!("route-{ri}-{ci}")))
                    .accessibility_label(
                        t!(
                            "%{source} to %{destination}: %{value}",
                            source = name(source.id()),
                            destination = name(destination.id()),
                            value = value
                        )
                        .to_string(),
                    )
                    .w(px(112.))
                    .h(px(row_height))
                    .rounded_none()
                    .border_0()
                    .bg(if selected {
                        theme::soft(theme::controls::FOCUS)
                    } else if edge.is_some() {
                        theme::controls::RAISED
                    } else if ri % 2 == 0 {
                        theme::SURFACE
                    } else {
                        theme::WINDOW_BG
                    })
                    .text_size(px(theme::TEXT_SM))
                    .text_color(if edge.is_some() {
                        theme::controls::FOCUS
                    } else {
                        theme::TEXT_FAINT
                    })
                    // Design 21 §2: cell values (localized "Muted", dB
                    // readouts) ellipsize inside the fixed cell instead of
                    // spilling into neighbors.
                    .child(div().min_w_0().truncate().child(value))
                    .on_click(move |_, _, cx| {
                        this.update(cx, |s, cx| {
                            s.selection.route = Some((src, dst));
                            // Single click selects the cell; a double click
                            // also opens the inspector.
                            if s.element_double_clicked(StudioShell::element_key(
                                "route",
                                (src, dst),
                            )) {
                                s.open_inspector();
                            }
                            cx.notify();
                        })
                    }),
            );
        }
        grid = grid.child(row);
    }
    let this = cx.entity();
    div()
        .id("matrix-page")
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .overflow_hidden()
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
                        .border_color(theme::BORDER)
                        .overflow_hidden()
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .h(px(row_height))
                                .child(
                                    div()
                                        .w(px(156.))
                                        .flex_none()
                                        .p(px(theme::SPACE_2))
                                        .bg(theme::controls::RAISED)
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
                                        .w(px(156.))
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

pub(crate) fn inspector(shell: &StudioShell, cx: &Context<StudioShell>) -> AnyElement {
    let state = shell.state.read(cx);
    let snapshot = &state.snapshot.graph;
    let mut view = panel("matrix-inspector", &shell.inspector.scroll);
    if let Some((source, destination)) = shell.selection.route
        && let Some((src, dst, channels)) = find_nodes(snapshot, source, destination)
    {
        let edge = snapshot
            .graph
            .edges()
            .iter()
            .find(|e| e.src_port() == source && e.dst_port() == destination);
        view = view.child(inspector_identity(
            t!("Connection"),
            theme::controls::FOCUS,
            heading(dst.clone()),
        ));
        let mut groups = inspector_sections().child(inspector_section(
            shell,
            cx,
            InspectorSection::RouteEndpoints,
            t!("Route endpoints"),
            None,
            || {
                inspector_section_body()
                    .child(detail(&t!("From"), src))
                    .child(detail(&t!("To"), dst))
                    .child(label(t!("%{channels} ch", channels = channels)))
                    .child(div().flex().child(match edge {
                        Some(edge) if edge.params().mute => badge(t!("Muted"), theme::WARNING),
                        Some(_) => badge(t!("Connected"), theme::controls::FOCUS),
                        None => badge(t!("Not connected"), theme::TEXT_MUTED),
                    }))
            },
        ));
        if let Some(edge) = edge {
            let id = edge.id();
            let params = *edge.params();
            groups = groups.child(inspector_section(
                shell,
                cx,
                InspectorSection::Send,
                t!("Send"),
                None,
                || {
                    inspector_section_body()
                        .child(dial_bank(
                            shell,
                            &[Dial::SendGain(id), Dial::SendPan(id)],
                            cx,
                        ))
                        .child(detail(
                            &t!("Tap"),
                            match params.tap {
                                moiren_core::graph::SendTap::PreFader => t!("Pre-fader"),
                                moiren_core::graph::SendTap::PostFader => t!("Post-fader"),
                            },
                        ))
                        .child(
                            button(
                                "mute-route",
                                if params.mute {
                                    t!("Unmute route")
                                } else {
                                    t!("Mute route")
                                },
                            )
                            .icon(if params.mute {
                                ActionIcon::Volume
                            } else {
                                ActionIcon::VolumeOff
                            })
                            .on_click(edit(
                                cx.entity(),
                                GraphEdit::SetSend {
                                    edge: id,
                                    params: SendParams {
                                        mute: !params.mute,
                                        ..params
                                    },
                                },
                            )),
                        )
                },
            ));
        }
        view = view.child(groups.child(hairline()));
        if edge.is_none() {
            view = view.child(
                button("connect-route", t!("Connect"))
                    .icon(ActionIcon::Link)
                    .variant(ButtonVariant::Primary)
                    .on_click(edit(
                        cx.entity(),
                        GraphEdit::Connect {
                            source,
                            destination,
                        },
                    )),
            );
        }
        let this = cx.entity();
        view = view.when(shell.presentation.page() != Page::Graph, |view| {
            view.child(
                button("show-in-graph", t!("Show in Graph"))
                    .icon(ActionIcon::ZoomScan)
                    .on_click(move |_, _, cx| {
                        this.update(cx, |s, cx| {
                            s.selection.node = None;
                            s.set_page(Page::Graph, cx);
                            s.open_inspector();
                        })
                    }),
            )
        });
        if let Some(edge) = edge {
            view = view.child(
                button("disconnect-route", t!("Disconnect"))
                    .icon(ActionIcon::Unlink)
                    .variant(ButtonVariant::Danger)
                    .on_click(edit(cx.entity(), GraphEdit::Disconnect(edge.id()))),
            );
        }
    } else {
        let message = if shell.selection.route.is_some() {
            t!("This connection no longer exists. Select a cell.")
        } else {
            t!("Select an intersection to inspect or change a direct connection.")
        };
        view = view
            .child(inspector_caption(t!("Connection")))
            .child(empty_state(
                "route-inspector-empty",
                "icons/arrows-horizontal.svg",
                None,
                message,
            ));
    }
    panel_host(
        "matrix-inspector",
        &shell.inspector.scroll,
        view.gpui_test_observe(),
    )
    .into_any_element()
}

fn find_nodes(
    snapshot: &crate::service::GraphSnapshot,
    source: PortId,
    destination: PortId,
) -> Option<(String, String, usize)> {
    find_route(&snapshot.graph, source, destination, |id| {
        snapshot.node(id).map(|node| node.label.clone())
    })
}

/// The selected route's endpoint display names and the source's width, for
/// the connection inspector. `label` resolves a node's user label. Every
/// input port resolves now that sidechains are grid columns (design 27): a
/// sidechain destination carries the SC suffix whatever the node's main
/// input count, a main input on a multi-main-input node keeps the
/// "input N" suffix.
fn find_route(
    graph: &LogicalGraph,
    source: PortId,
    destination: PortId,
    label: impl Fn(NodeId) -> Option<String>,
) -> Option<(String, String, usize)> {
    let src = graph
        .nodes()
        .iter()
        .find(|n| n.outputs().iter().any(|p| p.id() == source))?;
    let dst = graph
        .nodes()
        .iter()
        .find(|n| n.inputs().iter().any(|p| p.id() == destination))?;
    let mut from = label(src.id())?;
    let mut to = label(dst.id())?;
    if src.outputs().len() > 1 {
        let index = src.outputs().iter().position(|port| port.id() == source)?;
        from.push_str(&t!(" · output %{index}", index = index + 1));
    }
    let dst_port = dst.inputs().iter().find(|p| p.id() == destination)?;
    if dst_port.kind() == PortKind::Sidechain {
        to.push_str(&t!(" · SC"));
    } else if main_input_count(dst) > 1 {
        let index = main_input_index(dst, destination)?;
        to.push_str(&t!(" · input %{index}", index = index + 1));
    }
    Some((from, to, src.channels()))
}

/// The grid's input columns: every node's inputs in port order, enumerated
/// per node. The index is the position among the node's main inputs — the
/// column header's "in N" counts main inputs only — and is 0 for a
/// sidechain column, whose header carries the SC mark instead (design 27).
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
/// numbered "name / in N" caption, a sidechain column carries the node's
/// name and the SC mark.
fn input_column_label(name: &str, kind: PortKind, main_index: usize) -> String {
    match kind {
        PortKind::Main => {
            t!("%{name} / in %{index}", name = name, index = main_index + 1).to_string()
        }
        PortKind::Sidechain => t!("%{name} · SC", name = name).to_string(),
    }
}
