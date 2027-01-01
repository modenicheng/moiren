//! The connection inspector shared by Graph, Mixer and Matrix, plus the
//! verdicts and the dangerous-disconnect confirmation the Matrix grid and
//! this panel share.
//!
//! FRONTEND §7.5 keeps one connection panel for all three routing views;
//! §7.3 says a selected intersection is explained here. The grid itself
//! stays a table of values, so the panel is the one place a route's
//! endpoints, send parameters and actions live.
//!
//! A connection the graph would refuse is never dispatched. The input
//! dropdown settled that rule in design 22 D8: [`LogicalGraph::can_connect`]
//! answers exactly what `connect` would, so the grid's double click and this
//! panel's Connect button ask it first and show the reason instead of
//! submitting an edit the service would only reject. Connect stays a plain
//! undoable edit; only the dangerous direction — disconnecting — asks
//! before it cuts, through the repository's two-step confirmation pattern
//! (design 28 R-10), shared with the node inspector's delete.

use crate::service::GraphEdit;
use crate::ui::inspector::DangerTarget;
use crate::ui::inspector::dials::{Dial, dial_bank};
#[cfg(test)]
pub(crate) use crate::ui::ports::RouteVerdict;
pub(crate) use crate::ui::ports::classify as route_verdict;
use crate::ui::ports::{InputMark, input_mark, pre_fader_tap_supported};
use crate::ui::shell::controls::*;
use crate::ui::widgets::segmented::SegmentedControl;
use moiren_core::graph::{EdgeId, LogicalGraph, NodeId, PortId, SendParams, SendTap};

use super::*;

/// The selected route's edge id, read from the live graph rather than a
/// render snapshot: the panel may have been painted before the service
/// published the edge it is about to cut.
fn live_edge(
    shell: &StudioShell,
    cx: &Context<StudioShell>,
    source: PortId,
    destination: PortId,
) -> Option<moiren_core::graph::EdgeId> {
    shell
        .state
        .read(cx)
        .snapshot
        .graph
        .graph
        .edges()
        .iter()
        .find(|edge| edge.src_port() == source && edge.dst_port() == destination)
        .map(|edge| edge.id())
}

fn dispatch(shell: &mut StudioShell, cx: &mut Context<StudioShell>, edit: GraphEdit) {
    shell
        .state
        .update(cx, |state, _| state.dispatch(AppRequest::EditGraph(edit)));
}

/// One tap point of the selected send: a structural edit (the prepared
/// routing rewires), journaled like every other send change.
fn set_tap(
    this: Entity<StudioShell>,
    edge: EdgeId,
    params: SendParams,
    tap: SendTap,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) {
    move |_, _, cx| {
        if params.tap == tap {
            return;
        }
        this.update(cx, |shell, cx| {
            dispatch(
                shell,
                cx,
                GraphEdit::SetSend {
                    edge,
                    params: SendParams { tap, ..params },
                },
            );
            cx.notify();
        });
    }
}

/// The send's tap point, laid out like a `detail` row: where the source
/// supports a pre-fader tap ([`pre_fader_tap_supported`], the mixer's own
/// boundary) the value is the shared segmented Pre-fader / Post-fader
/// switch; otherwise the plain read-only value, so no node is offered a
/// switch the engine would refuse.
fn tap_row(
    shell: &StudioShell,
    cx: &Context<StudioShell>,
    edge: EdgeId,
    params: SendParams,
    source: NodeId,
) -> Div {
    let value: AnyElement = if pre_fader_tap_supported(&shell.state.read(cx).snapshot.graph, source)
    {
        SegmentedControl::new("route-tap")
            .size(ControlSize::Xs)
            .segment(
                t!("Pre-fader"),
                params.tap == SendTap::PreFader,
                set_tap(cx.entity(), edge, params, SendTap::PreFader),
            )
            .segment(
                t!("Post-fader"),
                params.tap == SendTap::PostFader,
                set_tap(cx.entity(), edge, params, SendTap::PostFader),
            )
            .into_any_element()
    } else {
        div()
            .min_w_0()
            .flex_1()
            .text_role(theme::TextRole::Label)
            .text_color(theme::fg::PRIMARY)
            .child(match params.tap {
                SendTap::PreFader => t!("Pre-fader"),
                SendTap::PostFader => t!("Post-fader"),
            })
            .into_any_element()
    };
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(theme::SPACE_3))
        .py(px(theme::SPACE_1_5))
        .child(label(t!("Tap")))
        .child(value)
}

/// The grid's and the panel's one disconnect press: the first press arms
/// the in-place question, a press past the dead zone on the same route
/// cuts the edge. The edit stays undoable in the graph journal like every
/// other routing edit.
pub(crate) fn press_disconnect(
    shell: &mut StudioShell,
    source: PortId,
    destination: PortId,
    cx: &mut Context<StudioShell>,
) {
    if !shell.press_danger(DangerTarget::DisconnectRoute(source, destination), cx) {
        return;
    }
    if let Some(edge) = live_edge(shell, cx, source, destination) {
        dispatch(shell, cx, GraphEdit::Disconnect(edge));
    }
    cx.notify();
}

/// One press on a grid cell: always selects (and opens the inspector), and
/// only a double click acts — connecting an empty allowed pair, or arming
/// the disconnect question on a wired one. An armed cell's next single
/// press confirms, so the confirmation costs one deliberate press, not
/// another double click. A blocked pair never dispatches; the selected
/// cell's panel shows why.
pub(crate) fn press_cell(
    shell: &mut StudioShell,
    source: PortId,
    destination: PortId,
    double: bool,
    cx: &mut Context<StudioShell>,
) {
    shell.selection.select_route(Some((source, destination)));
    shell.open_inspector();
    // The question belongs to the object the inspector shows: selecting
    // another cell retires a stale arming before this press is judged.
    shell.sync_danger(cx);
    let target = DangerTarget::DisconnectRoute(source, destination);
    let armed = shell.danger_armed(target, cx);
    if live_edge(shell, cx, source, destination).is_some() {
        if double || armed {
            press_disconnect(shell, source, destination, cx);
        }
    } else if double {
        let verdict = route_verdict(
            &shell.state.read(cx).snapshot.graph.graph,
            source,
            destination,
        );
        if !verdict.blocked() {
            dispatch(
                shell,
                cx,
                GraphEdit::Connect {
                    source,
                    destination,
                },
            );
        }
    }
    cx.notify();
}

pub(crate) fn inspector(shell: &StudioShell, cx: &Context<StudioShell>) -> AnyElement {
    let state = shell.state.read(cx);
    let snapshot = &state.snapshot.graph;
    let mut view = panel("matrix-inspector", &shell.inspector.read(cx).scroll);
    if let Some((source, destination)) = shell.selection.route
        && let Some((src, dst, channels)) =
            find_nodes(snapshot, &state.snapshot.plugins, source, destination)
    {
        let edge = snapshot
            .graph
            .edges()
            .iter()
            .find(|e| e.src_port() == source && e.dst_port() == destination);
        let disconnect_armed =
            shell.danger_armed(DangerTarget::DisconnectRoute(source, destination), cx);
        view = view.child(inspector_identity(
            t!("Connection"),
            theme::signal::ACTIVE,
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
                        Some(edge) if edge.params().mute => {
                            badge(t!("Muted"), theme::state::PENDING)
                        }
                        Some(_) => badge(t!("Connected"), theme::signal::ACTIVE),
                        None => badge(t!("Not connected"), theme::fg::SECONDARY),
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
                        .child(tap_row(shell, cx, id, params, edge.src()))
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
            let verdict = route_verdict(&snapshot.graph, source, destination);
            view = match verdict.reason() {
                // A doomed Connect would only produce a rejected edit and a
                // fault; the reason sits in the panel and the button is
                // dead, the input dropdown's rule (design 22 D8).
                Some(reason) => view
                    .child(
                        div()
                            .id("matrix-connect-blocked")
                            .gpui_test_observe()
                            .aria_label(reason.clone())
                            .child(label(reason.clone())),
                    )
                    .child(
                        button("connect-route", t!("Connect"))
                            .icon(ActionIcon::Link)
                            .disabled(true)
                            .tooltip(reason),
                    ),
                None => view.child(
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
                ),
            };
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
        // The destructive direction is the last action (FRONTEND §7.5) and
        // asks first: the resting face names the edit, the armed face asks
        // the same short question the grid's cell does, and a confirming
        // press cuts the edge through the one shared confirmation state.
        if edge.is_some() {
            view = view.child(
                button(
                    "disconnect-route",
                    if disconnect_armed {
                        t!("Disconnect?")
                    } else {
                        t!("Disconnect")
                    },
                )
                .icon(ActionIcon::Unlink)
                .variant(ButtonVariant::Danger)
                .on_click({
                    let this = cx.entity();
                    move |_, _, cx| {
                        this.update(cx, |shell, cx| {
                            press_disconnect(shell, source, destination, cx);
                        });
                    }
                }),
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
                ActionIcon::ArrowsHorizontal.path(),
                None,
                message,
            ));
    }
    panel_host(view.gpui_test_observe()).into_any_element()
}

fn find_nodes(
    snapshot: &crate::service::GraphSnapshot,
    plugins: &crate::service::PluginLibrary,
    source: PortId,
    destination: PortId,
) -> Option<(String, String, usize)> {
    find_route(
        &snapshot.graph,
        source,
        destination,
        |id| snapshot.node(id).map(|node| node.label.clone()),
        |node, port| input_mark(snapshot, plugins, node, port),
    )
}

/// The selected route's endpoint display names and the source's width, for
/// the connection inspector. `label` resolves a node's user label and
/// `mark` classifies an input port (design 27 R-8); what names the
/// destination beyond its node's own name comes from [`input_suffix`], so
/// the inspector reads a column the same way the grid's cell labels do.
pub(crate) fn find_route(
    graph: &LogicalGraph,
    source: PortId,
    destination: PortId,
    label: impl Fn(NodeId) -> Option<String>,
    mark: impl Fn(NodeId, PortId) -> InputMark,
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
    if let Some(suffix) = input_suffix(dst, destination, mark(dst.id(), destination)) {
        to.push_str(&suffix);
    }
    Some((from, to, src.channels()))
}

#[cfg(test)]
mod tests {
    // Deliberately no `use super::*`: the pages prelude re-exports gpui's
    // `test` attribute macro, so under that glob the plain `#[test]` below
    // would expand into itself until the recursion limit. Import the units
    // under test by name.
    use super::{RouteVerdict, route_verdict};
    use moiren_core::graph::{LogicalGraph, NodeKind, SendParams};

    #[test]
    fn verdicts_name_the_actual_obstacle() {
        let mut graph = LogicalGraph::new();
        let source = graph.create_node(NodeKind::Source, 2).unwrap();
        let gain = graph.create_node(NodeKind::Gain, 2).unwrap();
        let mono = graph.create_node(NodeKind::Gain, 1).unwrap();
        let downstream = graph.create_node(NodeKind::Gain, 2).unwrap();
        let out = graph.get_node(source).unwrap().outputs()[0].id();
        let gain_in = graph.get_node(gain).unwrap().inputs()[0].id();
        let gain_out = graph.get_node(gain).unwrap().outputs()[0].id();
        let mono_in = graph.get_node(mono).unwrap().inputs()[0].id();
        let downstream_in = graph.get_node(downstream).unwrap().inputs()[0].id();

        // The valid pair is allowed and says nothing.
        assert_eq!(route_verdict(&graph, out, gain_in), RouteVerdict::Allowed);
        assert!(RouteVerdict::Allowed.reason().is_none());

        // A node's own output into its own input is named as such.
        assert_eq!(
            route_verdict(&graph, gain_out, gain_in),
            RouteVerdict::SelfRoute
        );
        assert!(RouteVerdict::SelfRoute.reason().is_some());

        // Widths that differ name both counts.
        assert_eq!(
            route_verdict(&graph, out, mono_in),
            RouteVerdict::Width { from: 2, to: 1 }
        );
        assert!(
            RouteVerdict::Width { from: 2, to: 1 }
                .reason()
                .is_some_and(|reason| reason.contains('2') && reason.contains('1'))
        );

        // An occupied input refuses a second edge.
        graph
            .connect(gain_out, downstream_in, SendParams::default())
            .unwrap();
        assert_eq!(
            route_verdict(&graph, out, downstream_in),
            RouteVerdict::Refused,
            "the occupied input refuses a second edge"
        );
        // A downstream node feeding the gain back would close a loop
        // (gain → downstream → gain).
        let downstream_out = graph.get_node(downstream).unwrap().outputs()[0].id();
        assert_eq!(
            route_verdict(&graph, downstream_out, gain_in),
            RouteVerdict::Loop,
            "the downstream gain's output would close a loop back into the gain"
        );
    }

    /// The connection panel's table: every verdict it can reach keeps its
    /// classification and its exact copy after the verdict moved to
    /// `ui::ports`. Width and Refused are the two reasons the mixer dropdown
    /// also shows; all four refusal sentences stay on their existing keys.
    #[test]
    fn verdict_table_pins_classification_and_reason_copy() {
        use moiren_i18n::t;
        let mut graph = LogicalGraph::new();
        let source = graph.create_node(NodeKind::Source, 2).unwrap();
        let gain = graph.create_node(NodeKind::Gain, 2).unwrap();
        let mono = graph.create_node(NodeKind::Gain, 1).unwrap();
        let downstream = graph.create_node(NodeKind::Gain, 2).unwrap();
        let out = graph.get_node(source).unwrap().outputs()[0].id();
        let gain_in = graph.get_node(gain).unwrap().inputs()[0].id();
        let gain_out = graph.get_node(gain).unwrap().outputs()[0].id();
        let mono_in = graph.get_node(mono).unwrap().inputs()[0].id();
        let downstream_in = graph.get_node(downstream).unwrap().inputs()[0].id();
        graph
            .connect(gain_out, downstream_in, SendParams::default())
            .unwrap();
        let downstream_out = graph.get_node(downstream).unwrap().outputs()[0].id();

        let cases = [
            (out, gain_in, RouteVerdict::Allowed),
            (gain_out, gain_in, RouteVerdict::SelfRoute),
            (out, mono_in, RouteVerdict::Width { from: 2, to: 1 }),
            (out, downstream_in, RouteVerdict::Refused),
            (downstream_out, gain_in, RouteVerdict::Loop),
        ];
        for (from, to, expected) in cases {
            let verdict = route_verdict(&graph, from, to);
            assert_eq!(verdict, expected, "{expected:?}");
            let expected_reason: Option<String> = match expected {
                RouteVerdict::Allowed => None,
                RouteVerdict::SelfRoute => Some(t!("A node cannot feed itself").into_owned()),
                RouteVerdict::Loop => {
                    Some(t!("This connection would create a feedback loop").into_owned())
                }
                RouteVerdict::Width { from, to } => Some(
                    t!(
                        "Channel counts differ (%{from} → %{to})",
                        from = from,
                        to = to
                    )
                    .into_owned(),
                ),
                RouteVerdict::Refused => Some(t!("This connection is not possible").into_owned()),
                RouteVerdict::Full => unreachable!("the matrix never classifies fullness"),
            };
            assert_eq!(
                verdict.reason().map(|reason| reason.to_string()),
                expected_reason,
                "{expected:?} reason"
            );
        }
    }
}
