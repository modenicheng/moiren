//! The strip's I/O block: one input row, the global Sends head and the send
//! list with its level bars. Routing rows retain graph edge/port identity,
//! including parallel connections.
//!
//! The block replaces the former two collapsible sections with the approved
//! prototype's single compact form: the input row answers "what feeds this
//! strip, and what can I do about it" (a checkbox dropdown behind the ghost
//! +/− button manages every input against the node's port cap), and the
//! sends live under a uniform-height list so every strip's cached body —
//! balance, fader, meter, title — starts at the same y and the meters line
//! up across the page.
use super::*;
use crate::service::{GraphEdit, GraphSnapshot, PluginLibrary};
use crate::ui::editors::send_readout_gain;
use crate::ui::ports::{
    InputMark, RouteVerdict, classify, input_mark, main_in_edges, main_input_count,
    main_input_index, main_inputs,
};
use crate::ui::widgets::anchored_popover;
use crate::ui::widgets::fader::{SEND_BAR_H, send_bar};
use crate::ui::widgets::layout::{PopoverSurface, RoutingTag};
use crate::ui::widgets::occluding_page::{claim_presses, occluding_page};
use crate::ui::widgets::overlay_scrollbar::{notify_owner, scroll_region};
use gpui_kit::base::ScrollbarAxis;
use gpui_kit::component::{Icon, Sizable, Size};
use moiren_core::graph::{Edge, PortId};

// --- I/O block geometry (the approved prototype's measurements) -------------
// No value here may depend on a strip's content: the block's height in each
// state is a page-wide constant. Rows truncate, the send list scrolls, and
// nothing grows.

/// The input row: 24 px of row plus its 1 px bottom rule.
const INPUT_ROW_H: f32 = 25.;
/// The Sends head, content-free so the collapsed block keeps its height.
const SENDS_HEAD_H: f32 = 22.;
/// One send row.
const SEND_ROW_H: f32 = 20.;
/// The send slot: row + flush bar; the bar's lower half doubles as the row
/// gap and the drag hit area, so slots stack with no extra margins.
const SEND_SLOT_H: f32 = SEND_ROW_H + SEND_BAR_H * 2.;
/// The send list's uniform row budget, shared by every strip; further sends
/// scroll inside the fixed height. The prototype's approved default.
const SEND_ROW_BUDGET: usize = 2;
/// The send list's fixed height: a 2 px top inset plus the budget.
const SEND_LIST_H: f32 = 2. + (SEND_ROW_BUDGET as f32) * SEND_SLOT_H;
/// The sends block's breathing room under the list / head.
const IO_BLOCK_PB: f32 = 4.;

/// The expanded I/O block's height: input row + head + list + bottom inset +
/// the block's 1 px bottom rule. `io` keeps this on every strip regardless
/// of how many inputs or sends it has.
// Referenced only by the headless suites, which compile as a separate
// target — the lib build itself never reads them.
#[cfg(feature = "gpui-test")]
#[allow(dead_code)]
pub(crate) const IO_EXPANDED_H: f32 = INPUT_ROW_H + SENDS_HEAD_H + SEND_LIST_H + IO_BLOCK_PB + 1.;
/// The globally collapsed I/O block: the send list folds away everywhere.
#[cfg(feature = "gpui-test")]
#[allow(dead_code)]
pub(crate) const IO_COLLAPSED_H: f32 = INPUT_ROW_H + SENDS_HEAD_H + IO_BLOCK_PB + 1.;

/// The input dropdown's box, measured against the strip's inner width (the
/// prototype hung it 4 px in from both strip edges).
const POPOVER_WIDTH: f32 = MixerPresentation::STRIP_WIDTH - 8.;
/// Row height inside the dropdown, for placing and scrolling.
const POPOVER_ROW_H: f32 = 24.;
/// The dropdown never grows past this; further candidates scroll.
const POPOVER_MAX_H: f32 = 260.;
/// The dropdown's head + padding, over the rows' height.
const POPOVER_CHROME_H: f32 = 30.;

/// A workstation glyph at the rows' small icon size. Icon resolves inherited
/// text color before painting, so a ghost button's color styles the glyph.
fn icon(path: &'static str) -> Icon {
    Icon::default()
        .path(path)
        .with_size(Size::Size(px(theme::ICON_SM)))
}

/// A routing row's click: the first click selects the edge (the Inspector
/// shows the route), a double click jumps to the Graph page with the same
/// edge selected — the connection becomes a highlighted wire there.
fn route_click(
    this: Entity<StudioShell>,
    ports: (moiren_core::graph::PortId, moiren_core::graph::PortId),
) -> impl Fn(&ClickEvent, &mut Window, &mut App) {
    move |event, _, cx| {
        let jump = event.click_count() == 2;
        this.update(cx, |shell, cx| {
            let exists = shell
                .state
                .read(cx)
                .snapshot
                .graph
                .graph
                .edges()
                .iter()
                .any(|edge| (edge.src_port(), edge.dst_port()) == ports);
            if !exists {
                return;
            }
            shell.selection.select_route(Some(ports));
            if jump {
                shell.set_page(Page::Graph, cx);
            }
            shell.chrome.inspector_open = true;
            cx.notify();
        });
    }
}

pub(super) fn send_edit(
    this: Entity<StudioShell>,
    id: EdgeId,
    change: impl Fn(&mut SendParams) + 'static,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) {
    move |_, _, cx| {
        this.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| {
                if let Ok(edge) = state.snapshot.graph.graph.get_edge(id) {
                    let mut params = *edge.params();
                    change(&mut params);
                    state.dispatch(AppRequest::EditGraph(GraphEdit::SetSend {
                        edge: id,
                        params,
                    }));
                }
            });
            cx.notify();
        })
    }
}

/// Opens the strip's input dropdown: one dropdown at a time page-wide, hung
/// from the input row's registered rect.
fn open_input_popover(
    this: &Entity<StudioShell>,
    node: NodeId,
    anchor: &std::rc::Rc<std::cell::Cell<Bounds<Pixels>>>,
    cx: &mut App,
) {
    let anchor = anchor.get();
    this.update(cx, |shell, cx| {
        shell.mixer.presentation.input_popover = Some(InputPopover { node, anchor });
        cx.notify();
    });
}

/// Hover bookkeeping shared by the input and send rows: one notified field
/// per change drives the hover-revealed affordances (the dB readout, the
/// remove button) that a parent-hover selector cannot style. The strip id
/// rides along so the same edge's two rows (a source's send row and its
/// target's input row) reveal independently.
fn track_hover(
    this: &Entity<StudioShell>,
    key: (NodeId, EdgeId),
) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
    let this = this.clone();
    move |hovered, _, cx| {
        this.update(cx, |shell, cx| {
            let next = hovered.then_some(key);
            if shell.mixer.presentation.hovered_route != next {
                shell.mixer.presentation.hovered_route = next;
                cx.notify();
            }
        })
    }
}

/// The selected rows' 2 px accent bar on the left edge; the soft accent wash
/// rides on the row itself, so the selected connection reads the same way on
/// both the input and the send row.
fn accent_bar() -> Div {
    div()
        .absolute()
        .left_0()
        .top_0()
        .bottom_0()
        .w(px(theme::ACCENT_BAR_W))
        .bg(theme::accent::DEFAULT)
}

/// An 18 px ghost icon button: no fill, no border, hover only. The rows'
/// trailing controls all share this column (the +/−, the send arrows, the
/// PRE/POST toggle), which is what keeps the row text on one baseline.
///
/// The dense 18 px box is the approved mixer exception; it is a real button
/// so it still joins the tab order, shows keyboard focus, and activates from
/// Enter/Space without giving up the pointer geometry.
fn ghost_button(
    id: SharedString,
    glyph: impl IntoElement,
    tip: String,
    lit: bool,
    revealed: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    base::Button::new(id)
        .accessibility_label(tip.clone())
        .flex_none()
        .size(px(18.))
        .rounded(px(3.))
        .text_color(if lit {
            theme::accent::DEFAULT
        } else {
            theme::fg::MUTED
        })
        // A hover-revealed control (the single input's −) rests invisible
        // until its row's hover flips the flag.
        .opacity(if revealed { 1. } else { 0. })
        .cursor_pointer()
        .hover(|style| {
            style
                .text_color(theme::fg::PRIMARY)
                .bg(theme::surface::HOVER)
        })
        .focus_visible(|style| {
            // A hover-hidden control still has to show itself when the
            // keyboard reaches it, or focus lands on something invisible.
            style
                .opacity(1.)
                .text_color(theme::border::FOCUS)
                .bg(theme::soft(theme::border::FOCUS))
        })
        // The row underneath selects on click; the button owns its own click
        // so a +/− press never selects or jumps the row's edge. The stop has
        // to ride the click, not the press: a bubble-phase mouse-down stop on
        // this element runs before the shared button's own focus transfer
        // (listeners dispatch in reverse registration order) and would leave
        // the control unreachable from the keyboard.
        .on_click(move |event, window, cx| {
            cx.stop_propagation();
            on_click(event, window, cx);
        })
        .child(glyph)
        .tooltip(move |window, cx| component::tooltip::Tooltip::new(tip.clone()).build(window, cx))
        .into_any_element()
}

/// The strip's whole I/O block: the input row and the sends block, both
/// rendered live outside the strip's cached panel (they change at edit rate
/// and own a scroll container).
pub(super) fn io(
    shell: &StudioShell,
    entry: &GraphNodeState,
    cx: &Context<StudioShell>,
) -> impl IntoElement {
    div()
        .id(SharedString::from(format!("io-{:?}", entry.id)))
        .flex()
        .flex_col()
        .flex_none()
        .w_full()
        .child(input_row(shell, entry, cx))
        .child(sends_block(shell, entry.id, cx))
        .gpui_test_observe()
}

/// The mark of the port an edge lands on — what the strip's `SC` / `AUX`
/// tags say (design 27 R-8). A destination that no longer resolves reads
/// `Main`: nothing is named for it.
fn destination_mark(
    graph: &GraphSnapshot,
    plugins: &PluginLibrary,
    edge: &moiren_core::graph::Edge,
) -> InputMark {
    input_mark(graph, plugins, edge.dst(), edge.dst_port())
}

/// The input row answers "what feeds this strip, and what can I do about it":
///  - a node with no input ports (sources) shows a dead 无输入, no affordance;
///  - an empty node that can take input shows 无输入 and an always-visible +
///    opening the checkbox dropdown;
///  - a multi-input node keeps the + plus an `n/max` chip, and the dropdown
///    manages every input;
///  - a single-input node swaps + for − once occupied, which fades in while
///    the pointer is anywhere over the row, not only over the icon;
///  - the edge shown is the selected route when it feeds the strip, else the
///    first edge (main inputs first, sidechain inputs after); sidechain
///    edges never count toward the cap, the n/max chip or the dropdown, and
///    the sidechain tag — `SC` on a declared sidechain, `AUX` on an
///    unconfirmed extra input (design 27 R-8) — stays visible while any
///    sidechain-kind input is wired, lit when the row stands on one, faint
///    otherwise, and clicking it walks those routes in port order
///    (design 27).
fn input_row(
    shell: &StudioShell,
    entry: &GraphNodeState,
    cx: &Context<StudioShell>,
) -> impl IntoElement {
    let graph = &shell.state.read(cx).snapshot.graph;
    let plugins = &shell.state.read(cx).snapshot.plugins;
    let id = entry.id;
    // The ordinary input ports are the cap: each port is single-connection,
    // so "n/max" is how many of them are wired. A sidechain input never
    // counts here (design 27 §3.2): the cap, the chip and the dropdown read
    // main inputs alone.
    let node = graph.graph.get_node(id).ok();
    let dynamic = node.is_some_and(|node| node.kind() == moiren_core::graph::NodeKind::Bus);
    let cap = node.map_or(0, main_input_count);
    let ins: Vec<_> = main_in_edges(&graph.graph, id).collect();
    // The sidechain-kind edges into this strip, in the node's port order,
    // each with its mark (design 27 R-8): each sidechain input is
    // single-connection, so per port there is at most one edge and an
    // unwired port produces no entry. Real candidate-graph edges the row
    // may stand for below, but nothing is managed through them — the cap,
    // the counts and the dropdown all read `ins` alone (design 27).
    let side_ins: Vec<_> = node
        .iter()
        .flat_map(|node| node.inputs().iter())
        .filter(|port| port.kind() == moiren_core::graph::PortKind::Sidechain)
        .filter_map(|port| {
            let edge = graph
                .graph
                .edges()
                .iter()
                .find(|edge| edge.dst_port() == port.id())?;
            Some((edge, destination_mark(graph, plugins, edge)))
        })
        .collect();
    let this = cx.entity();
    // The row's window rect, registered at paint: the dropdown hangs from it.
    let row_bounds = std::rc::Rc::new(std::cell::Cell::new(Bounds::<Pixels>::default()));

    if cap == 0 && !dynamic {
        // A source cannot take input; the row states that instead of hinting
        // at an operation that does not exist.
        return div()
            .id(SharedString::from(format!("input-none-{id:?}")))
            .flex()
            .items_center()
            .gap(px(theme::SPACE_1))
            .h(px(INPUT_ROW_H))
            .pl(px(theme::SPACE_2))
            .pr(px(theme::SPACE_1))
            .border_b_1()
            .border_color(theme::border::DEFAULT)
            .text_size(px(theme::TEXT_XS))
            .text_color(theme::fg::MUTED)
            .child(icon("icons/arrow-left.svg"))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(t!("No inputs").to_string()),
            )
            .gpui_test_observe();
    }

    // The edge the row stands for: the selected route when it feeds this
    // strip, otherwise the first edge — main inputs first, sidechain inputs
    // after, so a sidechain route can represent the strip while every count
    // and button below stays main-input-only (design 27).
    let edge = representative_edge(shell.selection.route, &ins, &side_ins);

    let selected =
        edge.is_some_and(|edge| shell.selection.route == Some((edge.src_port(), edge.dst_port())));
    let muted = edge.is_some_and(|edge| edge.params().mute);
    // The representative edge lands on a sidechain-kind input: its mark
    // lights the tag, names the route line's port and makes a tag press
    // advance to the next such edge (design 27 R-8).
    let row_mark = edge.map(|edge| destination_mark(graph, plugins, edge));
    let name = edge
        .and_then(|edge| graph.node(edge.src()))
        .map(crate::ui::presentation::display_label)
        .unwrap_or_else(|| t!("No inputs").into_owned());

    let (chip, sc_chip, button) = input_row_chips(InputRowChips {
        this: &this,
        row_bounds: &row_bounds,
        graph,
        id,
        dynamic,
        cap,
        ins: &ins,
        side_ins: &side_ins,
        edge,
        row_mark,
        hovered_route: shell.mixer.presentation.hovered_route,
    });

    let row_id = edge
        .map(|edge| format!("input-{:?}", edge.id()))
        .unwrap_or_else(|| format!("input-empty-{id:?}"));
    let mut row = div()
        .id(SharedString::from(row_id))
        .relative()
        .flex()
        .items_center()
        .gap(px(theme::SPACE_1))
        .h(px(INPUT_ROW_H))
        .pl(px(theme::SPACE_2))
        .pr(px(theme::SPACE_1))
        .border_b_1()
        .border_color(theme::border::DEFAULT)
        // The input's name reads at the label size (audit 03 §3.3: 10 → 12
        // / 16 / 400); the row's fixed height does the clipping.
        .text_role(theme::TextRole::Label)
        .text_color(if muted {
            theme::fg::MUTED
        } else {
            theme::fg::SECONDARY
        })
        .hover(|style| style.bg(theme::surface::RAISED))
        .child(icon("icons/arrow-left.svg"))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .when(edge.is_none(), |name| name.text_color(theme::fg::MUTED))
                .child(name),
        );
    if let Some(sc_chip) = sc_chip {
        row = row.child(sc_chip);
    }
    if let Some(chip) = chip {
        row = row.child(chip);
    }
    row = row.child(button);
    if let Some(edge) = edge {
        // The ports' display positions, off the nodes' own port lists.
        let (input_port, source_port) = port_position_text(graph, id, edge, row_mark);
        let edge_id = edge.id();
        row = row
            .when(selected, |row| {
                row.bg(theme::soft(theme::accent::DEFAULT))
                    .child(accent_bar())
            })
            .tooltip({
                let text = t!(
                    "%{name} · out %{source_port} → %{target} · in %{port}",
                    name = graph
                        .node(edge.src())
                        .map(crate::ui::presentation::display_label)
                        .unwrap_or_else(|| t!("Unknown").into_owned()),
                    source_port = source_port,
                    target = entry.label,
                    port = input_port,
                )
                .into_owned();
                move |window, cx| component::tooltip::Tooltip::new(text.clone()).build(window, cx)
            })
            .on_hover(track_hover(&this, (id, edge_id)))
            .on_click(route_click(this, (edge.src_port(), edge.dst_port())));
    }
    row.child(
        canvas(move |bounds, _, _| row_bounds.set(bounds), |_, _, _, _| {})
            .absolute()
            .inset_0(),
    )
    .gpui_test_observe()
}

/// The edge the row stands for: the selected route when it feeds this strip,
/// otherwise the first edge — main inputs first, sidechain inputs after, so a
/// sidechain route can represent the strip while every count and button stays
/// main-input-only (design 27).
fn representative_edge<'a>(
    selection: Option<(PortId, PortId)>,
    ins: &[&'a Edge],
    side_ins: &[(&'a Edge, InputMark)],
) -> Option<&'a Edge> {
    ins.iter()
        .chain(side_ins.iter().map(|(edge, _)| edge))
        .find(|edge| selection == Some((edge.src_port(), edge.dst_port())))
        .or_else(|| {
            ins.first()
                .or_else(|| side_ins.first().map(|(edge, _)| edge))
        })
        .copied()
}

/// The route a sidechain tag press selects: the next sidechain edge in port
/// order (wrapping) when the row already stands on one, else the first.
fn side_chip_target<'a>(
    edge: Option<&Edge>,
    sidechain: bool,
    side_ins: &[(&'a Edge, InputMark)],
) -> Option<(&'a Edge, InputMark)> {
    if side_ins.is_empty() {
        return None;
    }
    let at = if sidechain {
        edge.and_then(|edge| side_ins.iter().position(|side| side.0.id() == edge.id()))
            .map_or(0, |at| (at + 1) % side_ins.len())
    } else {
        0
    };
    Some(side_ins[at])
}

/// The route line's port labels: the destination's sidechain term (`SC` /
/// `AUX`) or its ordinary-input position, and the source's output position.
fn port_position_text(
    graph: &GraphSnapshot,
    id: NodeId,
    edge: &Edge,
    row_mark: Option<InputMark>,
) -> (String, usize) {
    let input_port = match row_mark.and_then(InputMark::term) {
        // A sidechain-kind destination has no ordinary-input position: the
        // route line names it by its mark instead of a number.
        Some(term) => term.to_owned(),
        None => (graph
            .graph
            .get_node(id)
            .ok()
            .and_then(|node| main_input_index(node, edge.dst_port()))
            .unwrap_or(0)
            + 1)
        .to_string(),
    };
    let source_port = graph
        .graph
        .get_node(edge.src())
        .ok()
        .and_then(|node| {
            node.outputs()
                .iter()
                .position(|port| port.id() == edge.src_port())
        })
        .unwrap_or(0)
        + 1;
    (input_port, source_port)
}

/// Everything the input row's trailing controls read, derived once by
/// [`input_row`].
struct InputRowChips<'a> {
    this: &'a Entity<StudioShell>,
    row_bounds: &'a std::rc::Rc<std::cell::Cell<Bounds<Pixels>>>,
    graph: &'a GraphSnapshot,
    id: NodeId,
    dynamic: bool,
    cap: usize,
    ins: &'a [&'a Edge],
    side_ins: &'a [(&'a Edge, InputMark)],
    edge: Option<&'a Edge>,
    row_mark: Option<InputMark>,
    hovered_route: Option<(NodeId, EdgeId)>,
}

/// The input row's trailing controls in paint order: the `n/max` cap chip,
/// the `SC`/`AUX` tag and the `+`/`−` button (design 27).
fn input_row_chips(
    chips: InputRowChips<'_>,
) -> (Option<AnyElement>, Option<AnyElement>, AnyElement) {
    let InputRowChips {
        this,
        row_bounds,
        graph,
        id,
        dynamic,
        cap,
        ins,
        side_ins,
        edge,
        row_mark,
        hovered_route,
    } = chips;
    let sidechain = row_mark.is_some_and(|mark| mark != InputMark::Main);
    let multi = dynamic || cap > 1;
    let manage_tip = t!(
        "Manage inputs (%{used} of %{max})",
        used = ins.len(),
        max = cap
    )
    .into_owned();
    let chip = (!dynamic && multi && !ins.is_empty())
        .then(|| {
            let this = this.clone();
            let bounds = row_bounds.clone();
            let tip = manage_tip.clone();
            div()
                .id(SharedString::from(format!("input-cap-{id:?}")))
                .flex_none()
                .h(px(14.))
                .px(px(3.))
                .rounded(px(2.))
                .font_family(theme::FONT_MONO)
                // Mono/Metric Small at the 10 px floor (audit 03 §3.3). The
                // chip keeps its 14 px height and line box: the row
                // constants above derive from them, so the block's height
                // does not move with the type.
                .text_size(px(theme::TEXT_XS))
                .line_height(px(14.))
                .text_color(theme::fg::MUTED)
                .cursor_pointer()
                .hover(|style| {
                    style
                        .text_color(theme::fg::PRIMARY)
                        .bg(theme::surface::HOVER)
                })
                .child(format!("{}/{}", ins.len(), cap))
                .tooltip(move |window, cx| {
                    component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| open_input_popover(&this, id, &bounds, cx))
                .gpui_test_observe()
        })
        .map(|element| element.into_any_element());
    // The sidechain tag rides the chip column styled like the n/max chip,
    // written `SC` or `AUX` after the route's mark (design 27 R-8). It is
    // there as long as the strip has any sidechain-kind input — a wired
    // sidechain input must stay reachable from the strip even while the row
    // stands on a main edge (the review's gap) — lit when the row stands on
    // one, faint otherwise. A press selects a sidechain route: the first one
    // when the row is on a main edge, else the next in port order (wrapping),
    // so every sidechain input of a plugin stays one press away; the press is
    // stopped so the row's own click does not also fire.
    let sc_chip = side_chip_target(edge, sidechain, side_ins)
        .map(|(side_edge, side_mark)| {
            let tip = graph
                .node(side_edge.src())
                .map(crate::ui::presentation::display_label)
                .unwrap_or_else(|| t!("Unknown").into_owned());
            let tip = input_tag_tip(side_mark, tip);
            let tone = if sidechain {
                theme::chip::SELECTED
            } else {
                theme::chip::NEUTRAL
            };
            let this = this.clone();
            div()
                .id(SharedString::from(format!(
                    "input-{}-{id:?}",
                    side_mark.term().unwrap_or_default().to_lowercase()
                )))
                .flex_none()
                .flex()
                .h(px(14.))
                .rounded(px(theme::radius::XS))
                .bg(tone.bg)
                .text_color(tone.fg)
                .cursor_pointer()
                .hover(|style| {
                    style
                        .text_color(theme::fg::PRIMARY)
                        .bg(theme::surface::HOVER)
                })
                .child(RoutingTag::new(side_mark.term().unwrap_or_default()).inherit_colors())
                .tooltip(move |window, cx| {
                    component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(route_click(
                    this,
                    (side_edge.src_port(), side_edge.dst_port()),
                ))
                .gpui_test_observe()
        })
        .map(|element| element.into_any_element());
    let button = if ins.is_empty() || multi {
        let tip = if dynamic {
            t!("Choose inputs").into_owned()
        } else if ins.is_empty() {
            t!("Add input (up to %{max})", max = cap).into_owned()
        } else {
            manage_tip
        };
        let this = this.clone();
        let bounds = row_bounds.clone();
        ghost_button(
            SharedString::from(format!("input-add-{id:?}")),
            icon("icons/plus.svg"),
            tip,
            false,
            true,
            move |_, _, cx| open_input_popover(&this, id, &bounds, cx),
        )
    } else {
        // The single input's remove control: invisible until the pointer is
        // over the row, so the row reads as a plain label at rest.
        let edge_id = edge.expect("single-input row with its edge").id();
        let revealed = hovered_route == Some((id, edge_id));
        let ports = edge.map(|edge| (edge.src_port(), edge.dst_port()));
        let this = this.clone();
        ghost_button(
            SharedString::from(format!("input-remove-{id:?}")),
            icon("icons/minus.svg"),
            t!("Remove this input").into_owned(),
            false,
            revealed,
            move |_, _, cx| {
                this.update(cx, |shell, cx| {
                    // Deselect before the dispatch: the route is known here,
                    // gone by the time the publish lands.
                    if shell.selection.route == ports {
                        shell.selection.route = None;
                    }
                    shell.state.update(cx, |state, _| {
                        state.dispatch(AppRequest::EditGraph(GraphEdit::Disconnect(edge_id)));
                    });
                    shell.mixer.presentation.input_popover = None;
                    cx.notify();
                })
            },
        )
    };
    (chip, sc_chip, button)
}

/// The tag's tooltip: which kind of input the route lands on, and from where.
fn input_tag_tip(mark: InputMark, name: String) -> String {
    match mark {
        // A main input never wears the tag: it rides sidechain-kind inputs only.
        InputMark::Main | InputMark::Sidechain => {
            t!("Sidechain input: %{name}", name = name).into_owned()
        }
        InputMark::Aux => t!("Aux input: %{name}", name = name).into_owned(),
    }
}

/// The Sends block: the uniform head (label left, global fold chevron right)
/// and, when not globally collapsed, the fixed-height send list.
fn sends_block(shell: &StudioShell, id: NodeId, cx: &Context<StudioShell>) -> Div {
    let collapsed = shell.mixer.presentation.sends_collapsed;
    let this = cx.entity();
    let head = div()
        .id(SharedString::from(format!("sends-head-{id:?}")))
        .flex()
        .items_center()
        .justify_between()
        .h(px(SENDS_HEAD_H))
        // 10 px left sits the label on the rows' text inset; 4 px right puts
        // the chevron's stroke on the ghost buttons' icon column.
        .pl(px(10.))
        .pr(px(theme::SPACE_1))
        .text_color(theme::fg::MUTED)
        .cursor_pointer()
        .hover(|style| style.text_color(theme::fg::PRIMARY))
        .child(
            div()
                .text_size(px(theme::TEXT_CAPTION))
                .font_weight(FontWeight::SEMIBOLD)
                .child(t!("SENDS").to_string()),
        )
        .child(
            div()
                .size(px(18.))
                .flex()
                .items_center()
                .justify_center()
                .child(if collapsed {
                    icon("icons/chevron-right.svg")
                } else {
                    icon("icons/chevron-down.svg")
                }),
        )
        .tooltip(|window, cx| {
            component::tooltip::Tooltip::new(
                t!("Collapse or expand the sends of every strip").into_owned(),
            )
            .build(window, cx)
        })
        .on_click(move |_, _, cx| {
            this.update(cx, |shell, cx| {
                shell.mixer.presentation.sends_collapsed =
                    !shell.mixer.presentation.sends_collapsed;
                cx.notify();
            })
        })
        .gpui_test_observe();
    let block = div()
        .flex()
        .flex_col()
        .flex_none()
        .pb(px(IO_BLOCK_PB))
        .border_b_1()
        .border_color(theme::border::DEFAULT)
        .child(head);
    if collapsed {
        return block;
    }
    let scrolls = &shell.mixer.presentation.row_scrolls[&id];
    let this = cx.entity();
    let graph = &shell.state.read(cx).snapshot.graph;
    let mut rows = div()
        .id(SharedString::from(format!("send-rows-{id:?}")))
        .flex()
        .flex_col()
        .w_full()
        .h_full()
        .pt(px(2.))
        .track_scroll(&scrolls.send)
        .restrict_scroll_to_axis()
        .overflow_y_scroll()
        .on_scroll_wheel(notify_owner(this));
    let mut count = 0;
    for edge in graph.graph.edges().iter().filter(|edge| edge.src() == id) {
        count += 1;
        rows = rows.child(send_slot(shell, edge, cx));
    }
    if count == 0 {
        rows = rows.child(
            label(t!("No sends"))
                .pl(px(10.))
                .pt(px(theme::SPACE_0_5))
                .text_size(px(theme::TEXT_XS)),
        );
    }
    block.child(
        scroll_region(
            SharedString::from(format!("scrollbar-send-rows-{id:?}")),
            &scrolls.send,
            ScrollbarAxis::Vertical,
            rows,
        )
        // The page-wide constant: empty strips reserve the same list height,
        // which is what keeps every later row of every strip aligned.
        .flex_none()
        .h(px(SEND_LIST_H)),
    )
}

/// One send: the row (arrow-as-mute, target, hover-revealed dB, PRE/POST)
/// with the level bar flush under it.
fn send_slot(
    shell: &StudioShell,
    edge: &moiren_core::graph::Edge,
    cx: &Context<StudioShell>,
) -> AnyElement {
    let id = edge.id();
    let params = *edge.params();
    let pre = params.tap == SendTap::PreFader;
    let strip_id = edge.src();
    let target = edge.dst();
    let selected = shell.selection.route == Some((edge.src_port(), edge.dst_port()));
    let this = cx.entity();
    let graph = &shell.state.read(cx).snapshot.graph;
    let plugins = &shell.state.read(cx).snapshot.plugins;
    let value = crate::ui::presentation::db_text_bare(send_readout_gain(
        shell.mixer.presentation.sends.get(&id),
        params.gain,
        cx,
    ));
    let editing = shell.mixer.presentation.editing_send == Some(id);
    let revealed = shell.mixer.presentation.hovered_route == Some((strip_id, id));

    // The row's leading arrow is the send's enable/mute toggle: lit = sending,
    // dimmed = muted. Same 18 px ghost hit box as the PRE/POST button.
    let (arrow_color, arrow_opacity) = if params.mute {
        (theme::fg::MUTED, 0.55)
    } else {
        (theme::accent::DEFAULT, 1.)
    };
    let arrow_tip = if params.mute {
        t!("Send muted — click to enable; the gain is preserved").into_owned()
    } else {
        t!("Send enabled — click to mute; the gain is preserved").into_owned()
    };
    let mute = send_edit(this.clone(), id, |params| params.mute = !params.mute);
    let tap = send_edit(this.clone(), id, |params| {
        params.tap = if params.tap == SendTap::PreFader {
            SendTap::PostFader
        } else {
            SendTap::PreFader
        };
    });

    let mut row = div()
        .id(SharedString::from(format!("send-row-{id:?}")))
        .flex()
        .items_center()
        .gap(px(theme::SPACE_1))
        .h(px(SEND_ROW_H))
        .pl(px(theme::SPACE_2))
        .pr(px(theme::SPACE_1_5))
        // The send's target name reads at the label size (audit 03 §3.3).
        .text_role(theme::TextRole::Label)
        .text_color(if params.mute {
            theme::fg::MUTED
        } else {
            theme::fg::SECONDARY
        })
        .cursor_pointer()
        .hover(|style| style.bg(theme::surface::RAISED))
        .on_hover(track_hover(&this, (strip_id, id)))
        .child(
            base::Button::new(SharedString::from(format!("send-mute-{id:?}")))
                .accessibility_label(arrow_tip.clone())
                .flex_none()
                .size(px(18.))
                .ml(px(-2.))
                .rounded(px(3.))
                .text_color(arrow_color)
                .opacity(arrow_opacity)
                .cursor_pointer()
                .hover(|style| style.bg(theme::surface::HOVER).opacity(1.))
                .focus_visible(|style| {
                    style
                        .opacity(1.)
                        .text_color(theme::border::FOCUS)
                        .bg(theme::soft(theme::border::FOCUS))
                })
                .child(icon("icons/arrow-right.svg"))
                .tooltip(move |window, cx| {
                    component::tooltip::Tooltip::new(arrow_tip.clone()).build(window, cx)
                })
                .on_click(move |event, window, cx| {
                    cx.stop_propagation();
                    mute(event, window, cx);
                }),
        )
        .child(
            div().flex_1().min_w_0().truncate().child(
                graph
                    .node(target)
                    .map(crate::ui::presentation::display_label)
                    .unwrap_or_default(),
            ),
        );
    // A send landing on a sidechain-kind input is tagged after the target's
    // name — `SC` on a declared sidechain, `AUX` on an unconfirmed extra
    // input (design 27 R-8) — so one source feeding the same strip's main
    // and extra inputs reads as distinct rows instead of same-named ones. A
    // label, not a control: no cursor, no handlers — a press falls through
    // to the row, which selects the route (design 27).
    if let Some(term) = destination_mark(graph, plugins, edge).term() {
        row = row.child(
            div()
                .id(SharedString::from(format!(
                    "send-{}-{id:?}",
                    term.to_lowercase()
                )))
                .flex_none()
                .flex()
                .h(px(14.))
                .child(RoutingTag::new(term))
                .gpui_test_observe(),
        );
    }
    // The dB readout: hover-revealed (the row's width belongs to the target
    // name at rest), click-to-type through the shared underline editor.
    // 37 px holds the widest text, `-120.0`, at the 10 px mono floor (6 ×
    // 0.586 em ≈ 35.16 px, +1.84 spare — audit 03 §3.3); the editor takes
    // the same size so the text neither moves nor resizes when it opens.
    if editing {
        row = row.child(
            div()
                .id(SharedString::from(format!("send-value-{id:?}")))
                .flex_none()
                .w(px(37.))
                .font_family(theme::FONT_MONO)
                .child(underline_editor(
                    &shell.mixer.presentation.send_inputs[&id],
                    px(theme::TEXT_XS),
                    TextAlign::Right,
                    shell.mixer.presentation.refused_entry.as_deref(),
                )),
        );
    } else {
        row = row.child(
            div()
                .id(SharedString::from(format!("send-value-{id:?}")))
                .flex_none()
                .w(px(37.))
                .text_right()
                .font_family(theme::FONT_MONO)
                .text_size(px(theme::TEXT_XS))
                .text_color(if selected {
                    theme::fg::SECONDARY
                } else {
                    theme::fg::MUTED
                })
                .opacity(if revealed { 1. } else { 0. })
                .cursor_pointer()
                .child(value)
                .tooltip(|window, cx| {
                    component::tooltip::Tooltip::new(crate::ui::editors::send_entry_hint())
                        .build(window, cx)
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(start_send_edit(this.clone(), id))
                .gpui_test_observe(),
        );
    }
    row = row
        .child(
            ghost_button(
                SharedString::from(format!("send-pre-{id:?}")),
                icon("icons/fader-scale.svg"),
                t!("PRE: after channel mode, balance and mute; before gain and Dim. POST: after gain and Dim.")
                    .into_owned(),
                pre,
                true,
                tap,
            ),
        );

    div()
        .flex()
        .flex_col()
        .flex_none()
        .child(
            row.when(selected, |row| {
                row.bg(theme::soft(theme::accent::DEFAULT))
                    .child(accent_bar())
            })
            .on_click(route_click(this, (edge.src_port(), edge.dst_port())))
            .gpui_test_observe(),
        )
        .child(
            div()
                .id(SharedString::from(format!("send-track-{id:?}")))
                // Flush under the row: no gap above the bar. The bar itself
                // carries the 4 px below as hit area.
                .child(send_bar(
                    &shell.mixer.presentation.sends[&id].state,
                    &shell.mixer.presentation.sends[&id].behavior,
                    params.mute,
                    cx,
                ))
                .gpui_test_observe(),
        )
        .into_any_element()
}

/// Click-to-type on the send readout: the editor's text was already synced
/// (the sync stands down only while `editing_send` names this edge), so
/// opening is focus + flag.
fn start_send_edit(
    this: Entity<StudioShell>,
    id: EdgeId,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) {
    move |_, window, cx| {
        this.update(cx, |shell, cx| {
            shell.cancel_open_entries(cx);
            if let Some(input) = shell.mixer.presentation.send_inputs.get(&id) {
                input.update(cx, |input, cx| input.select_all(window, cx));
                input.read(cx).focus_handle(cx).focus(window, cx);
                shell.mixer.presentation.editing_send = Some(id);
                cx.notify();
            }
        });
    }
}

// --- The input dropdown ------------------------------------------------------

/// The strip's open input dropdown, mounted over the whole page: an ordinary
/// form multi-select. One checkbox per candidate node — checked = connected,
/// unchecked = not — toggling connects/disconnects at once and the list
/// stays open for the next pick; once the node's input cap is reached every
/// unchecked row is visibly unavailable. Outside press or Escape closes it,
/// like every shell-root popover.
pub(crate) fn input_popover_overlay(
    shell: &StudioShell,
    window: &Window,
    cx: &Context<StudioShell>,
) -> AnyElement {
    let this = cx.entity();
    let Some(pop) = shell.mixer.presentation.input_popover else {
        return div().into_any_element();
    };
    let graph = shell.state.read(cx).snapshot.graph.clone();
    let Ok(node) = graph.graph.get_node(pop.node) else {
        return div().into_any_element();
    };
    let cap = main_input_count(node);
    let dynamic = node.kind() == moiren_core::graph::NodeKind::Bus;
    let ins: Vec<_> = main_in_edges(&graph.graph, pop.node).collect();
    // The input the next check connects to: every row is judged against the
    // exact connection its check would make.
    // Validate every row against the same prospective Bus input without
    // publishing it or cloning the graph once per row.
    let probe = dynamic.then(|| bus_input_probe(&graph.graph, pop.node));
    let (routing, free) = match probe.as_ref() {
        Some(Some((routing, port))) => (routing, Some(*port)),
        Some(None) => (&graph.graph, None),
        None => (&graph.graph, lowest_free_input(&graph.graph, pop.node)),
    };
    let target = InputChoice {
        dynamic,
        cap,
        free,
        routing,
    };
    let full = free.is_none();
    let mut count = 0usize;
    let mut rows: Vec<AnyElement> = Vec::new();
    for candidate in &shell.mixer.presentation.order {
        if *candidate == pop.node {
            continue;
        }
        // A node without outputs cannot feed anything: not a candidate, so
        // the list only ever offers legal connections.
        let Ok(candidate_node) = graph.graph.get_node(*candidate) else {
            continue;
        };
        if candidate_node.outputs().is_empty() {
            continue;
        }
        count += 1;
        rows.push(pop_row(&graph, pop.node, &target, *candidate, cx).into_any_element());
    }
    let height = (count as f32 * POPOVER_ROW_H + POPOVER_CHROME_H).min(POPOVER_MAX_H);
    let placed =
        anchored_popover::under_anchor(pop.anchor, POPOVER_WIDTH, height, window.viewport_size());
    let close = this.clone();
    let head = div()
        .flex()
        .items_center()
        .justify_between()
        .pl(px(10.))
        .pr(px(10.))
        .pt(px(theme::SPACE_1))
        .pb(px(theme::SPACE_1))
        .text_size(px(theme::TEXT_XS))
        .text_color(theme::fg::MUTED)
        .child(t!("Choose inputs").to_string())
        .child(
            div()
                .font_family(theme::FONT_MONO)
                .text_size(px(theme::TEXT_XS))
                .text_color(if full {
                    theme::status::WARNING
                } else {
                    theme::fg::MUTED
                })
                .child(if dynamic && !full {
                    ins.len().to_string()
                } else {
                    format!("{}/{}", ins.len(), cap)
                }),
        );
    occluding_page(
        "mixer-input-popover-page",
        true,
        move |cx| {
            close.update(cx, |shell, cx| {
                shell.mixer.presentation.input_popover = None;
                cx.notify();
            })
        },
        claim_presses(
            div()
                .id(SharedString::from(format!("input-popover-{:?}", pop.node)))
                .absolute()
                .left(px(placed.left))
                .top(px(placed.top))
                .child(
                    // The kit's panel face (r6, strong edge over the overlay
                    // surface) with no padding or gap of its own: the head
                    // keeps its 10 / 4 inset, the list scrolls under it, and
                    // the face clips both to the rounded corners. The
                    // positioned element around it keeps the id tests address
                    // and the press claim.
                    PopoverSurface::panel(SharedString::from(format!(
                        "input-popover-surface-{:?}",
                        pop.node
                    )))
                    .width(POPOVER_WIDTH)
                    .max_height(height)
                    .pad(0.)
                    .gap(0.)
                    .clip()
                    .child(head)
                    .child(
                        scroll_region(
                            "scrollbar-mixer-input-popover",
                            &shell.mixer.presentation.input_popover_scroll,
                            ScrollbarAxis::Vertical,
                            div()
                                .id("input-popover-scroll")
                                .max_h(px(height))
                                .flex()
                                .flex_col()
                                .track_scroll(&shell.mixer.presentation.input_popover_scroll)
                                .restrict_scroll_to_axis()
                                .overflow_y_scroll()
                                .children(rows),
                        )
                        .max_h(px(height)),
                    ),
                )
                .gpui_test_observe(),
        ),
    )
}

/// The node's lowest unwired ordinary input port: where the dropdown's next
/// check connects. Each input port takes one connection; a sidechain input
/// is never offered as the free port (design 27).
fn lowest_free_input(
    graph: &moiren_core::graph::LogicalGraph,
    node: NodeId,
) -> Option<moiren_core::graph::PortId> {
    main_inputs(graph.get_node(node).ok()?)
        .map(|port| port.id())
        .find(|port| graph.edges().iter().all(|edge| edge.dst_port() != *port))
}

fn bus_input_probe(
    graph: &moiren_core::graph::LogicalGraph,
    bus: NodeId,
) -> Option<(moiren_core::graph::LogicalGraph, moiren_core::graph::PortId)> {
    let channels = graph.get_node(bus).ok()?.channels();
    let mut probe = graph.clone();
    let port = probe.add_input_port(bus, channels).ok()?;
    Some((probe, port))
}

struct InputChoice<'a> {
    dynamic: bool,
    cap: usize,
    free: Option<moiren_core::graph::PortId>,
    routing: &'a moiren_core::graph::LogicalGraph,
}

/// Whether checking `candidate` could connect its first output to `free`,
/// the node's next free input: `None` when it can, else the shared verdict
/// naming the obstacle. The dropdown shows a blocked row dead instead of
/// dispatching a connection the service would only reject with a fault on
/// both strips. `Full` is the one mixer-only verdict — the graph has no
/// error for "no free input left", so the dropdown overlays it here when
/// `free` is `None`; every other verdict comes from `ui::ports::classify`.
fn connect_blocker(
    graph: &moiren_core::graph::LogicalGraph,
    candidate: NodeId,
    free: Option<moiren_core::graph::PortId>,
) -> Option<RouteVerdict> {
    let Some(free) = free else {
        return Some(RouteVerdict::Full);
    };
    let Some(source) = graph
        .get_node(candidate)
        .ok()
        .and_then(|node| node.outputs().first())
        .map(|port| port.id())
    else {
        return Some(RouteVerdict::Refused);
    };
    let verdict = classify(graph, source, free);
    verdict.blocked().then_some(verdict)
}

/// One dropdown row: checkbox + candidate name + the connected input port.
/// A row's click is its checkbox's click — the checkbox paints the state,
/// the row is its hit area, exactly like a form's label-wrapped control.
fn pop_row(
    graph: &crate::service::GraphSnapshot,
    node: NodeId,
    target: &InputChoice<'_>,
    candidate: NodeId,
    cx: &Context<StudioShell>,
) -> impl IntoElement {
    let this = cx.entity();
    let existing: Vec<_> = main_in_edges(&graph.graph, node)
        .filter(|edge| edge.src() == candidate)
        .collect();
    let connected = !existing.is_empty();
    // A checked row always works (unchecking releases its input); an
    // unchecked one only when the graph would take the connection.
    let blocked = if connected {
        None
    } else {
        connect_blocker(target.routing, candidate, target.free)
    };
    let disabled = blocked.is_some();
    let name = graph
        .node(candidate)
        .map(crate::ui::presentation::display_label)
        .unwrap_or_default();
    // The connected input's display position, for the trailing port label.
    let port = existing.first().and_then(|edge| {
        graph
            .graph
            .get_node(node)
            .ok()
            .and_then(|target| main_input_index(target, edge.dst_port()))
            .map(|at| at + 1)
    });
    let tip: String = if connected {
        t!("Connected — uncheck to disconnect").into_owned()
    } else {
        match blocked {
            Some(verdict) => verdict
                .mixer_reason(target.cap)
                .map_or_else(String::new, |reason| reason.to_string()),
            None if target.dynamic => t!("Check to connect to a new input").into_owned(),
            None => t!("Check to connect to the next free input").into_owned(),
        }
    };
    let row = div()
        .id(SharedString::from(format!("input-pop-row-{candidate:?}")))
        .flex()
        .items_center()
        .gap(px(theme::SPACE_1_5))
        .h(px(POPOVER_ROW_H))
        .px(px(10.))
        .text_size(px(theme::TEXT_XS))
        .text_color(if connected {
            theme::fg::PRIMARY
        } else {
            theme::fg::SECONDARY
        })
        .when(disabled, |row| row.opacity(0.4))
        .when(!disabled, |row| {
            row.cursor_pointer()
                .hover(|style| style.bg(theme::surface::HOVER))
        })
        .child(
            // The checkbox: accent-filled with the check glyph when wired,
            // an empty bordered box when not.
            div()
                .flex_none()
                .size(px(12.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(2.))
                .border_1()
                .border_color(if connected {
                    theme::accent::DEFAULT
                } else {
                    theme::border::STRONG
                })
                .bg(if connected {
                    theme::accent::DEFAULT
                } else {
                    theme::surface::CANVAS
                })
                .text_color(theme::surface::CANVAS)
                .when(connected, |box_| {
                    box_.child(
                        Icon::default()
                            .path("icons/check.svg")
                            .with_size(Size::Size(px(10.))),
                    )
                }),
        )
        .child(div().flex_1().min_w_0().truncate().child(name))
        .when_some(port, |row, port| {
            row.child(
                div()
                    .flex_none()
                    .font_family(theme::FONT_MONO)
                    .text_size(px(theme::TEXT_XS))
                    .text_color(theme::fg::MUTED)
                    .child(t!("In %{port}", port = port).to_string()),
            )
        })
        .tooltip(move |window, cx| component::tooltip::Tooltip::new(tip.clone()).build(window, cx));
    if disabled {
        // A blocked unchecked row is display-only: the click handler is not
        // attached at all, so the row neither fires nor lies about it.
        row.gpui_test_observe()
    } else {
        row.on_click(move |_, _, cx| toggle_connect(&this, node, candidate, cx))
            .gpui_test_observe()
    }
}

/// One checkbox toggle on the dropdown: connect to the lowest free input
/// port, or disconnect every edge this candidate feeds the node's ordinary
/// inputs with (an edge onto a sidechain input is neither shown as connected
/// nor released here, design 27). The list stays open for the next pick.
fn toggle_connect(this: &Entity<StudioShell>, node: NodeId, candidate: NodeId, cx: &mut App) {
    this.update(cx, |shell, cx| {
        let graph = shell.state.read(cx).snapshot.graph.clone();
        let removed: Vec<_> = main_in_edges(&graph.graph, node)
            .filter(|edge| edge.src() == candidate)
            .map(|edge| ((edge.src_port(), edge.dst_port()), edge.id()))
            .collect();
        if !removed.is_empty() {
            let routes: Vec<_> = removed.iter().map(|(ports, _)| *ports).collect();
            for (_, id) in removed {
                shell.state.update(cx, |state, _| {
                    state.dispatch(AppRequest::EditGraph(GraphEdit::Disconnect(id)));
                });
            }
            if shell
                .selection
                .route
                .is_some_and(|route| routes.contains(&route))
            {
                shell.selection.route = None;
            }
        } else {
            // Connect to the node's lowest free input port from the
            // candidate's first output — and only a connection the graph
            // takes, the same judgment that keeps blocked rows dead.
            let source = graph
                .graph
                .get_node(candidate)
                .ok()
                .and_then(|node| node.outputs().first().map(|port| port.id()));
            let dynamic = graph
                .graph
                .get_node(node)
                .is_ok_and(|node| node.kind() == moiren_core::graph::NodeKind::Bus);
            let edit = source.and_then(|source| {
                if dynamic {
                    let (probe, destination) = bus_input_probe(&graph.graph, node)?;
                    probe.can_connect(source, destination).ok()?;
                    Some(GraphEdit::ConnectBusInput { source, bus: node })
                } else {
                    let destination = lowest_free_input(&graph.graph, node)?;
                    graph.graph.can_connect(source, destination).ok()?;
                    Some(GraphEdit::Connect {
                        source,
                        destination,
                    })
                }
            });
            if let Some(edit) = edit {
                shell.state.update(cx, |state, _| {
                    state.dispatch(AppRequest::EditGraph(edit));
                });
            }
        }
        // The dropdown stays open (the live-apply multi-select); the next
        // render re-reads the graph and repaints the checkboxes.
        cx.notify();
    });
}

#[cfg(test)]
mod tests {
    // No `use super::*` here: it would bring gpui's `test` attribute macro
    // into scope, and the plain `#[test]` below would expand into itself.
    use super::{
        InputMark, RouteVerdict, connect_blocker, lowest_free_input, representative_edge,
        side_chip_target,
    };
    use moiren_core::graph::{Edge, LogicalGraph, NodeId, NodeKind, PortId, SendParams};

    /// A Source upstream of a plugin whose layout carries one sidechain
    /// input (design 27): the fixture the dropdown's free-input judgments
    /// are evidenced against.
    struct Fixture {
        graph: LogicalGraph,
        plugin: NodeId,
        out: PortId,
        main_in: PortId,
        sidechain: PortId,
    }

    fn fixture() -> Fixture {
        let mut graph = LogicalGraph::new();
        let source = graph.create_node(NodeKind::Source, 2).unwrap();
        let plugin = graph.create_node(NodeKind::Plugin, 2).unwrap();
        graph.sync_plugin_ports(plugin, 2, &[2, 1]).unwrap();
        let out = graph.get_node(source).unwrap().outputs()[0].id();
        let main_in = graph.get_node(plugin).unwrap().inputs()[0].id();
        let sidechain = graph.get_node(plugin).unwrap().inputs()[1].id();
        Fixture {
            graph,
            plugin,
            out,
            main_in,
            sidechain,
        }
    }

    #[test]
    fn an_occupied_sidechain_keeps_the_main_input_free() {
        let mut f = fixture();
        f.graph
            .connect(f.out, f.sidechain, SendParams::default())
            .unwrap();
        // Only the hidden port is wired; the next check still connects at
        // the main input.
        assert_eq!(lowest_free_input(&f.graph, f.plugin), Some(f.main_in));
    }

    #[test]
    fn an_occupied_main_input_leaves_no_free_input() {
        let mut f = fixture();
        f.graph
            .connect(f.out, f.main_in, SendParams::default())
            .unwrap();
        // The core evidence: the idle sidechain is not offered as the free
        // input — before this change the dropdown connected there.
        assert_eq!(lowest_free_input(&f.graph, f.plugin), None);
    }

    #[test]
    fn an_unwired_node_connects_at_its_main_input() {
        let f = fixture();
        assert_eq!(lowest_free_input(&f.graph, f.plugin), Some(f.main_in));
    }

    /// What the dropdown checks against the candidate's first output and the
    /// target's next free input: the verdict table pins the classification
    /// the page showed before `RouteVerdict` moved to `ui::ports`, and the
    /// shared reason copy is still the catalog key for width mismatches and
    /// for an input the graph otherwise refuses.
    #[test]
    fn connect_blocker_table_pins_the_verdicts_and_shared_reason_copy() {
        use moiren_i18n::t;
        let mut graph = LogicalGraph::new();
        let source = graph.create_node(NodeKind::Source, 2).unwrap();
        let target = graph.create_node(NodeKind::Gain, 2).unwrap();
        let downstream = graph.create_node(NodeKind::Gain, 2).unwrap();
        let mono = graph.create_node(NodeKind::Gain, 1).unwrap();
        let target_in = graph.get_node(target).unwrap().inputs()[0].id();
        let target_out = graph.get_node(target).unwrap().outputs()[0].id();
        let downstream_in = graph.get_node(downstream).unwrap().inputs()[0].id();
        graph
            .connect(target_out, downstream_in, SendParams::default())
            .unwrap();

        let cases = [
            (source, Some(target_in), None),
            (source, None, Some(RouteVerdict::Full)),
            (source, Some(downstream_in), Some(RouteVerdict::Refused)),
            (
                mono,
                Some(target_in),
                Some(RouteVerdict::Width { from: 1, to: 2 }),
            ),
            (downstream, Some(target_in), Some(RouteVerdict::Loop)),
        ];
        for (candidate, free, expected) in cases {
            assert_eq!(
                connect_blocker(&graph, candidate, free),
                expected,
                "candidate {candidate:?}, free {free:?}"
            );
        }
        assert_eq!(
            RouteVerdict::Width { from: 1, to: 917 }.reason(),
            Some(
                t!(
                    "Channel counts differ (%{from} → %{to})",
                    from = 1,
                    to = 917
                )
                .into()
            )
        );
        assert_eq!(
            RouteVerdict::Refused.reason(),
            Some(t!("This connection is not possible").into())
        );
        assert_eq!(
            RouteVerdict::Loop.mixer_reason(0),
            Some(
                t!("Would close a feedback loop — this source already listens to the strip").into()
            )
        );
        assert_eq!(
            RouteVerdict::Full.mixer_reason(8),
            Some(t!("Input limit reached (%{max}) — release one first", max = 8).into())
        );
    }

    /// The sidechain tag walks the strip's sidechain routes in port order and
    /// wraps; a row on a main edge starts at the first one.
    #[test]
    fn side_chip_target_walks_sidechain_routes_in_port_order_and_wraps() {
        let mut f = fixture();
        let second_side = f.graph.get_node(f.plugin).unwrap().inputs()[2].id();
        let main_edge = f
            .graph
            .connect(f.out, f.main_in, SendParams::default())
            .unwrap();
        let first_edge = f
            .graph
            .connect(f.out, f.sidechain, SendParams::default())
            .unwrap();
        let second_edge = f
            .graph
            .connect(f.out, second_side, SendParams::default())
            .unwrap();
        let main = f.graph.get_edge(main_edge).unwrap();
        let first = f.graph.get_edge(first_edge).unwrap();
        let second = f.graph.get_edge(second_edge).unwrap();
        let side_ins = [(first, InputMark::Sidechain), (second, InputMark::Aux)];

        assert_eq!(
            side_chip_target(Some(main), false, &side_ins).map(|(edge, mark)| (edge.id(), mark)),
            Some((first_edge, InputMark::Sidechain)),
            "a row on a main edge starts at the first sidechain route"
        );
        assert_eq!(
            side_chip_target(Some(first), true, &side_ins).map(|(edge, mark)| (edge.id(), mark)),
            Some((second_edge, InputMark::Aux)),
            "a sidechain row advances to the next sidechain route"
        );
        assert_eq!(
            side_chip_target(Some(second), true, &side_ins).map(|(edge, mark)| (edge.id(), mark)),
            Some((first_edge, InputMark::Sidechain)),
            "the last sidechain route wraps to the first"
        );
        assert_eq!(
            side_chip_target(Some(main), false, &[]),
            None,
            "no sidechain routes means no tag"
        );
    }

    /// The representative edge is the selected route when it feeds the strip,
    /// else the first main edge, else the first sidechain edge.
    #[test]
    fn representative_edge_prefers_the_selected_route_then_main_then_sidechain() {
        let mut f = fixture();
        let second_side = f.graph.get_node(f.plugin).unwrap().inputs()[2].id();
        let main_edge = f
            .graph
            .connect(f.out, f.main_in, SendParams::default())
            .unwrap();
        let first_edge = f
            .graph
            .connect(f.out, f.sidechain, SendParams::default())
            .unwrap();
        let second_edge = f
            .graph
            .connect(f.out, second_side, SendParams::default())
            .unwrap();
        let main = f.graph.get_edge(main_edge).unwrap();
        let first = f.graph.get_edge(first_edge).unwrap();
        let second = f.graph.get_edge(second_edge).unwrap();
        let main_ins = [main];
        let side_ins = [(first, InputMark::Sidechain), (second, InputMark::Aux)];
        let route = |edge: &Edge| Some((edge.src_port(), edge.dst_port()));

        assert_eq!(
            representative_edge(None, &main_ins, &side_ins).map(Edge::id),
            Some(main_edge)
        );
        assert_eq!(
            representative_edge(route(second), &main_ins, &side_ins).map(Edge::id),
            Some(second_edge),
            "the selected sidechain route represents the strip"
        );
        assert_eq!(
            representative_edge(route(main), &main_ins, &side_ins).map(Edge::id),
            Some(main_edge)
        );
        assert_eq!(
            representative_edge(None, &[], &side_ins).map(Edge::id),
            Some(first_edge),
            "without a main edge the first sidechain edge represents the strip"
        );
        assert_eq!(representative_edge(None, &[], &[]), None);
    }
}
