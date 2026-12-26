//! The node inspector sidebar: the selected node's full column. This root
//! module assembles the panel — inline rename, headline visualization,
//! channel strip, ports, and the delete action — and mounts the runtime
//! observation readout whose sampled snapshot (issue #118, modeled in
//! `crate::ui::monitoring`) keys the cached panel. The per-`NodeKind`
//! sections live in [`sections`]; the builtin processor's controls live in
//! [`builtin_controls`].

use moiren_i18n::t;

use super::*;
use crate::service::{DynamicsProcessor, GraphEdit};
use crate::ui::editors::{
    EditSurface, EditableValueFamily, fader_readout_gain, gain_db_text, node_controls,
    reset_clip_on_click, start_value_edit,
};
use crate::ui::inspector::dials::{Dial, dial_control};
use crate::ui::ports::{InputMark, input_mark, main_input_index};
use crate::ui::presentation::{db_text, dbfs_text};
use crate::ui::widgets::{
    fader::{fader, ruler},
    meters::channel_meter_width,
};
use controls::*;
use moiren_core::graph::{NodeKind, PortRole};

mod builtin_controls;
mod ducker;
pub(in crate::ui) mod media_controls;
pub(in crate::ui) mod plugins;
mod recorder_controls;
mod sections;
mod sidechain;

pub(crate) fn inspector(shell: &StudioShell, cx: &Context<StudioShell>) -> AnyElement {
    let state = shell.state.read(cx);
    let snapshot = &state.snapshot;
    let selected = snapshot
        .graph
        .graph
        .nodes()
        .iter()
        .find(|node| shell.selection.node == Some(node.id()));
    let mut view = panel("graph-inspector", &shell.inspector.read(cx).scroll);
    let Some(node) = selected else {
        let view = view
            .child(inspector_caption(t!("Inspector")))
            .child(
                div()
                    .id("inspector-empty")
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(theme::SPACE_4))
                    .child(
                        div()
                            .id("inspector-empty-art")
                            .flex()
                            .flex_none()
                            .w(px(EMPTY_TILE))
                            .h(px(EMPTY_TILE))
                            .items_center()
                            .justify_center()
                            .rounded(px(theme::RADIUS_LG))
                            .bg(theme::controls::RAISED)
                            .child(
                                component::Icon::default()
                                    .path("icons/zoom-scan.svg")
                                    .size(px(EMPTY_ICON))
                                    .text_color(theme::TEXT_FAINT),
                            )
                            .gpui_test_observe(),
                    )
                    .child(label(t!("Select a node to inspect its properties.")))
                    .gpui_test_observe(),
            )
            .gpui_test_observe();
        return panel_host("graph-inspector", &shell.inspector.read(cx).scroll, view)
            .into_any_element();
    };
    let id = node.id();
    let entry = snapshot.graph.node(id).expect("service node metadata");
    let display = crate::ui::presentation::display_label(entry);
    let editing = shell.inspector.read(cx).node_name_editing == Some(id);
    // The pencil replaces the heading with an editor in the same row.
    let name_control: AnyElement = if editing {
        div()
            .id("node-name-editor")
            .flex()
            .items_center()
            .gap(px(theme::SPACE_1))
            .child(
                crate::ui::widgets::text_input(&shell.inspector.read(cx).node_name).id("node-name"),
            )
            .child(
                button("node-name-confirm", t!("Confirm rename"))
                    .icon(ActionIcon::Check)
                    .icon_only()
                    .on_click({
                        let this = cx.entity();
                        move |_, _, cx| {
                            this.update(cx, |shell, cx| shell.confirm_node_rename(cx));
                        }
                    }),
            )
            .child(
                button("node-name-cancel", t!("Cancel rename"))
                    .icon(ActionIcon::Cancel)
                    .icon_only()
                    .on_click({
                        let this = cx.entity();
                        move |_, _, cx| {
                            this.update(cx, |shell, cx| shell.cancel_node_rename(cx));
                        }
                    }),
            )
            .into_any_element()
    } else {
        div()
            .id("node-name-display")
            .flex()
            .items_center()
            .gap(px(theme::SPACE_1_5))
            .child(heading(display))
            .child(
                button("node-name-rename", t!("Rename"))
                    .variant(ButtonVariant::Ghost)
                    .icon(ActionIcon::Pencil)
                    .icon_only()
                    .track_focus(&shell.inspector.read(cx).rename_focus)
                    .on_click({
                        let this = cx.entity();
                        move |_, window, cx| {
                            this.update(cx, |shell, cx| {
                                shell.begin_node_rename(id, window, cx);
                                cx.notify();
                            });
                        }
                    }),
            )
            .gpui_test_observe()
            .into_any_element()
    };
    view = view.child(inspector_identity(
        t!(node_catalog::kind_title(node.kind())),
        node_catalog::kind_tint(node.kind()),
        name_control,
    ));
    let mut groups = inspector_sections().child(inspector_section(
        shell,
        cx,
        InspectorSection::ChannelStrip,
        t!("Channel strip"),
        Some(t!("%{channels} ch", channels = node.strip_channels()).into()),
        || channel_strip(shell, entry, node.strip_channels(), cx),
    ));
    if node.kind() != NodeKind::Bus {
        groups = groups.child(inspector_section(
            shell,
            cx,
            InspectorSection::NodeParameters,
            t!("Node parameters"),
            None,
            || node_properties(shell, snapshot, node, entry, cx),
        ));
    }
    // The dynamics processors' sidechain detector front end (design 27,
    // S3c-3): its own collapsible group, open by default, with the requested
    // source as its collapsed summary. The Ducker keeps its sidechain
    // controls inside its Advanced group instead (it has no source choice).
    if let Some(processor) = DynamicsProcessor::of_kind(node.kind())
        .filter(|processor| *processor != DynamicsProcessor::Ducker)
        && let Some(settings) = processor.sidechain_on(node.kind(), entry)
    {
        groups = groups.child(inspector_section(
            shell,
            cx,
            InspectorSection::Sidechain,
            t!("Sidechain"),
            Some(sidechain::source_label(settings.source)),
            || sidechain::section(shell, node, settings, processor, cx),
        ));
    }
    if let Some(settings) = entry.builtin.ducker() {
        groups = groups.child(inspector_section(
            shell,
            cx,
            InspectorSection::DuckerAdvanced,
            t!("Advanced"),
            None,
            || ducker::advanced(shell, id, settings, cx),
        ));
    }
    groups = groups
        .child(inspector_section(
            shell,
            cx,
            InspectorSection::RuntimeObservation,
            t!("Runtime observation"),
            None,
            || node_observation(shell, node, cx),
        ))
        .child(inspector_section(
            shell,
            cx,
            InspectorSection::Ports,
            t!("Ports"),
            None,
            || node_ports(shell, &snapshot.graph, &snapshot.plugins, node, cx),
        ))
        .child(hairline());
    // The delete is destructive, so it asks in place first (the same
    // two-step confirmation as the media clear and the route disconnect):
    // the resting face names the edit, the armed face asks the short
    // question, and a press past the dead zone removes the node. The edit,
    // like every graph edit, stays undoable.
    let target = crate::ui::inspector::DangerTarget::DeleteNode(id);
    let armed = shell.danger_armed(target, cx);
    view.child(groups)
        .child(
            button(
                "remove-node",
                if armed {
                    t!("Delete node?")
                } else {
                    t!("Delete node")
                },
            )
            .icon(ActionIcon::Trash)
            .variant(ButtonVariant::Danger)
            .on_click({
                let this = cx.entity();
                move |_, _, cx| {
                    this.update(cx, |shell, cx| {
                        if shell
                            .press_danger(crate::ui::inspector::DangerTarget::DeleteNode(id), cx)
                        {
                            shell.state.update(cx, |state, _| {
                                state.dispatch(AppRequest::EditGraph(GraphEdit::RemoveNode(id)))
                            });
                        }
                        cx.notify();
                    });
                }
            }),
        )
        .gpui_test_observe()
        .into_any_element()
}

fn node_properties(
    shell: &StudioShell,
    snapshot: &crate::service::AppSnapshot,
    node: &moiren_core::graph::Node,
    entry: &crate::service::GraphNodeState,
    cx: &Context<StudioShell>,
) -> gpui_kit::Stateful<Div> {
    let id = node.id();
    let mut properties = div()
        .id("node-properties")
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_2))
        .flex_none();
    // The headline visualization (design 18 B4) leads the kind-specific
    // sections: the EQ's draggable control point and the dynamics family's
    // transfer curve render here.
    properties = match node.kind() {
        NodeKind::Eq => properties.child(super::eq_editor::eq_section(id, entry, shell, cx)),
        NodeKind::SpectrumAnalyzer => {
            properties.child(super::spectrum_view::spectrum_section(id, entry, shell, cx))
        }
        NodeKind::Compressor | NodeKind::Gate | NodeKind::Expander | NodeKind::Limiter => {
            properties.child(headline::dynamics_section(
                cx.entity(),
                node.kind(),
                entry,
                id,
                shell.inspector.read(cx).plots.clone(),
                headline::DYNAMICS_INSPECTOR_HEIGHT,
            ))
        }
        _ => properties,
    };
    if node.kind() == NodeKind::Source {
        // The class filter's stored half: which template created this node
        // (or what a restored project remembered). The live binding can
        // still override it — see `effective_source_class`.
        let stored = shell.graph_view.source_classes.get(&id).copied();
        properties = sections::source_section(properties, snapshot, entry, stored, id, shell, cx);
    }
    if node.kind() == NodeKind::Sink {
        properties = sections::sink_section(properties, snapshot, entry, cx);
    }
    if node.kind() == NodeKind::Plugin {
        properties = properties.child(plugins::plugin_section(shell, snapshot, entry, cx));
    }
    if node.kind() == NodeKind::Gain {
        properties = sections::gain_section(properties, shell, id, cx);
    }
    if node.kind() == NodeKind::Pan {
        properties = sections::pan_section(properties, shell, entry, id, cx);
    }
    if node.kind() == NodeKind::Compressor {
        properties = sections::compressor_section(properties, shell, id, cx);
    }
    if node.kind() == NodeKind::MediaPlaylist {
        properties = properties.child(media_controls::section(shell, snapshot, entry, cx));
    }
    properties.child(builtin_controls::builtin_controls(
        id,
        node,
        &entry.builtin,
        snapshot,
        shell,
        cx,
    ))
}

fn node_ports(
    shell: &StudioShell,
    graph: &crate::service::GraphSnapshot,
    plugins: &crate::service::PluginLibrary,
    node: &moiren_core::graph::Node,
    cx: &Context<StudioShell>,
) -> Div {
    let mut ports = inspector_section_body();
    let owner = node.id();
    let this = cx.entity();
    // The node's ports in order: every input, then every output. Each port
    // is classified once (design 27 R-8) and its mark names the row. The
    // selected port gets a soft primary wash, and clicking a row selects it.
    for port in node.inputs().iter().chain(node.outputs().iter()) {
        let port_id = port.id();
        let selected = shell.selection.port == Some(port_id);
        let mark = input_mark(graph, plugins, owner, port_id);
        let (label, value) = port_row(&graph.graph, node, port, mark);
        let row = div()
            .id(SharedString::from(format!("inspector-port-{port_id:?}")))
            .w_full()
            .rounded(px(theme::RADIUS_SM))
            .px(px(theme::SPACE_1))
            .cursor_pointer()
            .when(selected, |row| {
                row.bg(theme::soft(theme::controls::PRIMARY))
            })
            .on_click({
                let this = this.clone();
                move |_, _, cx| {
                    this.update(cx, |shell, cx| {
                        shell.selection.select_port(owner, port_id);
                        cx.notify();
                    });
                }
            })
            .child(detail(&label, value))
            .gpui_test_observe();
        ports = ports.child(row);
    }
    ports
}

/// One Ports-section row's (label, value) (design 27): a main input keeps
/// the "Input N" label over its port width; a sidechain-kind input shows
/// the channels actually wired into it — the source port's width where an
/// edge lands — or "Not connected" when none does, never an invented
/// number, named by its mark: `Sidechain input` where something declares
/// one, `Aux input` for the unconfirmed extras (R-8); an output keeps
/// "Output N" over its port width.
fn port_row(
    graph: &moiren_core::graph::LogicalGraph,
    node: &moiren_core::graph::Node,
    port: &moiren_core::graph::Port,
    mark: InputMark,
) -> (String, String) {
    match port.role() {
        PortRole::Output => {
            // The row's port comes from `node.outputs()` in `node_ports`,
            // so the position always resolves.
            let index = node
                .outputs()
                .iter()
                .position(|wired| wired.id() == port.id())
                .unwrap_or_default();
            (
                t!("Output %{index}", index = index + 1).into_owned(),
                t!("%{channels} ch", channels = port.channels()).into_owned(),
            )
        }
        PortRole::Input if mark != InputMark::Main => {
            let wired = graph
                .edges()
                .iter()
                .find(|edge| edge.dst_port() == port.id())
                .and_then(|edge| graph.get_port(edge.src_port()).ok())
                .map(|source| source.channels());
            let value = match wired {
                Some(channels) => t!("%{channels} ch", channels = channels).into_owned(),
                None => t!("Not connected").into_owned(),
            };
            // The mark names the row (design 27 R-8): an unconfirmed extra
            // input wires and sounds like a sidechain input, it just is
            // not called one.
            let label = match mark {
                InputMark::Sidechain => t!("Sidechain input"),
                _ => t!("Aux input"),
            };
            (label.into_owned(), value)
        }
        PortRole::Input => {
            // The arm's port is one of the main inputs `main_input_index`
            // enumerates, so the index always resolves.
            let index = main_input_index(node, port.id()).unwrap_or_default();
            (
                t!("Input %{index}", index = index + 1).into_owned(),
                t!("%{channels} ch", channels = port.channels()).into_owned(),
            )
        }
    }
}

fn node_observation(
    shell: &StudioShell,
    node: &moiren_core::graph::Node,
    cx: &Context<StudioShell>,
) -> AnyElement {
    let state = shell.state.read(cx);
    let running = state.snapshot.phase == crate::service::SessionPhase::Running;
    let managed = state
        .snapshot
        .signal_topics
        .node_levels
        .contains_key(&node.id());
    let eligible = running && managed;
    let status = if eligible {
        shell.state.read(cx).node_meters.status(node.id()).text()
    } else if managed {
        t!("Not running").to_string()
    } else {
        t!("Unavailable for this node").to_string()
    };
    let mut view = div()
        .id("node-observation")
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_1_5))
        .child(
            div()
                .id("node-observation-status")
                .child(detail(&t!("Status"), status))
                .gpui_test_observe(),
        );
    if !running && managed {
        view = view.child(label(t!("Start audio to observe this node.")));
    } else if !managed {
        view = view.child(label(t!(
            "This node has no managed level topic in the current service projection."
        )));
    }
    if let Some(levels) = eligible
        .then(|| shell.state.read(cx).node_meters.channel_levels(node.id()))
        .flatten()
    {
        let mut readings = div()
            .id("node-observation-levels")
            .flex()
            .flex_col()
            .gpui_test_observe();
        for (channel, level) in levels.iter().enumerate() {
            readings = readings
                .child(detail_mono(
                    &t!("Peak %{index}", index = channel + 1),
                    dbfs_text(level.marker),
                ))
                .child(detail_mono(
                    &t!("RMS %{index}", index = channel + 1),
                    dbfs_text(level.rms),
                ));
        }
        view = view.child(readings);
    }
    view.into_any_element()
}

impl StudioShell {
    /// Per-render graph-page housekeeping: exit a name edit whose node is no
    /// longer selected, drop selection members the graph no longer has, and
    /// keep the primary selection inside the canvas multi-selection.
    pub(crate) fn sync_node_name(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.inspector.read(cx).node_name_editing
            && self.selection.node != Some(id)
        {
            self.inspector.update(cx, |inspector, _| {
                inspector.node_name_editing = None;
            });
        }
        let snapshot = self.state.read(cx).snapshot.clone();
        self.selection.reconcile(&snapshot.graph.graph);
        // Materialize the presentation class of source nodes that arrived
        // without one — the default rig, projects saved before the split,
        // or any service-side topology step (undo/redo). The binding infers
        // the class exactly once; from here on the stored class is the
        // node's identity and later binding changes can never re-class it.
        for state in &snapshot.graph.nodes {
            if snapshot
                .graph
                .graph
                .get_node(state.id)
                .is_ok_and(|node| node.kind() == NodeKind::Source)
                && !self.graph_view.source_classes.contains_key(&state.id)
            {
                let class = super::binding_choices::effective_source_class(&snapshot, state, None);
                self.graph_view.source_classes.insert(state.id, class);
            }
        }
        // Entries outlive their node on purpose: node ids are never reused
        // within one graph lifetime, so an undo/redo of a spawn keeps its
        // template class. Wholesale replacement (project load) restarts the
        // id space and clears the map at that boundary instead.
        if let Some(id) = self.selection.node {
            if snapshot.graph.node(id).is_some() {
                self.selection.nodes.insert(id);
            } else {
                self.selection.node = None;
            }
        }
    }

    /// Commits the inline name edit: dispatches SetLabel unless the value is
    /// empty (treated as cancel). Enter, ✓ and focus loss land here.
    pub(crate) fn confirm_node_rename(&mut self, cx: &mut Context<Self>) {
        let Some((id, input)) = self.inspector.update(cx, |inspector, _| {
            inspector
                .node_name_editing
                .take()
                .map(|id| (id, inspector.node_name.clone()))
        }) else {
            return;
        };
        let label = input.read(cx).value().trim().to_string();
        if !label.is_empty() {
            self.state.update(cx, |state, _| {
                state.dispatch(AppRequest::EditGraph(GraphEdit::SetLabel {
                    node: id,
                    label,
                }))
            });
        }
        cx.notify();
    }

    /// Discards the inline name edit without touching the stored label.
    fn cancel_node_rename(&mut self, cx: &mut Context<Self>) {
        let cleared = self.inspector.update(cx, |inspector, _| {
            inspector.node_name_editing.take().is_some()
        });
        if cleared {
            cx.notify();
        }
    }
}

fn channel_strip(
    shell: &StudioShell,
    entry: &crate::service::GraphNodeState,
    channels: usize,
    cx: &Context<StudioShell>,
) -> Div {
    let id = entry.id;
    let slot = &shell.mixer.presentation.inspector_faders[&id];
    let meter_and_fader = div()
        .flex()
        .flex_col()
        .items_center()
        .flex_none()
        .gap(px(theme::SPACE_1))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(theme::SPACE_1))
                .h(px(140.))
                .my(px(theme::SPACE_3))
                .child(ruler())
                .child(inspector_meter_track(shell, cx.entity(), id, channels, cx))
                .child(fader(&slot.state, &slot.behavior, cx)),
        )
        .child(inspector_caption(t!("Fader")))
        .child({
            let state = EditState::of(
                shell
                    .mixer
                    .presentation
                    .fader_editor(EditSurface::Inspector)
                    == Some(id),
                shell.mixer.presentation.refused_entry.as_deref(),
            );
            let hint = match state {
                EditState::Refused(hint) => Some(hint),
                EditState::Open | EditState::Closed => None,
            };
            div()
                .w_full()
                .flex()
                .flex_col()
                .items_center()
                .child(
                    editable_value(
                        format!("inspector-fader-{id:?}"),
                        db_text(fader_readout_gain(Some(slot), entry.mixer.gain, cx)),
                        state,
                        &shell.mixer.presentation.value_inputs[&id],
                        start_value_edit(
                            cx.entity(),
                            EditSurface::Inspector,
                            EditableValueFamily::Fader,
                            id,
                            move |graph| {
                                graph
                                    .node(id)
                                    .map(|node| gain_db_text(node.mixer.gain))
                                    .unwrap_or_default()
                            },
                        ),
                        px(theme::TEXT_CAPTION),
                        TextAlign::Center,
                    )
                    .w_full()
                    .font_family(theme::FONT_MONO)
                    .gpui_test_observe(),
                )
                // The inspector column has room under the editor, so
                // the refused entry's range shows here outright; the
                // compact strip boxes carry it as the tooltip instead.
                .when_some(hint, |column, hint| {
                    column.child(entry_hint_line(hint).text_center())
                })
        });
    div()
        .flex()
        .gap(px(theme::SPACE_2))
        .child(meter_and_fader)
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .justify_center()
                .gap(px(theme::SPACE_3))
                .when(channels == 2, |col| {
                    col.child(dial_control(Dial::Balance(id), shell, cx).flex_none())
                })
                .child(node_controls(shell, entry, channels, cx)),
        )
}

/// The inspector's meter footprint: a painting-free canvas that registers
/// where this node's meter tracks sit, for the sidebar hot surface to paint
/// live bars at. Sized like the DOM meter it replaced.
fn inspector_meter_track(
    shell: &StudioShell,
    this: Entity<StudioShell>,
    id: moiren_core::graph::NodeId,
    channels: usize,
    cx: &App,
) -> impl IntoElement {
    let geometry = shell.inspector.read(cx).meters.clone();
    // Clicking the meter resets the clip latch, like every meter surface.
    div()
        .id(SharedString::from(format!("inspector-meter-{id:?}")))
        .w(px(channel_meter_width(channels)))
        .h_full()
        .flex_none()
        .on_mouse_down(
            MouseButton::Left,
            reset_clip_on_click(shell.state.clone(), this, id),
        )
        .child(
            canvas(
                move |bounds, window, _| {
                    geometry
                        .update(|geometry| geometry.register(id, bounds, window.content_mask()));
                },
                |_, _, _, _| {},
            )
            .size_full(),
        )
        .gpui_test_observe()
}

#[cfg(all(test, feature = "gpui-test"))]
mod danger_tests;

#[cfg(test)]
mod sidechain_tests {
    // Pure-function evidence for the Ports section's sidechain row (design
    // 27): a Compressor's sidechain input reports the channels actually
    // wired into it, says "Not connected" when none are, and never invents
    // a number; an unconfirmed extra input reads "Aux input" instead
    // (R-8); the main-input and output rows keep today's captions.

    // Deliberately no `use super::*`: the pages prelude re-exports gpui's
    // `test` attribute macro, so under that glob the plain `#[test]` below
    // would expand into itself until the recursion limit. Import the unit
    // under test by name.
    use super::{InputMark, port_row};
    use moiren_core::graph::{LogicalGraph, NodeId, NodeKind, SendParams};

    /// A bare stereo Compressor (design 27): the builtin layout is one
    /// main input plus one sidechain input, one main output.
    fn compressor() -> (LogicalGraph, NodeId) {
        let mut graph = LogicalGraph::new();
        let compressor = graph.create_node(NodeKind::Compressor, 2).unwrap();
        (graph, compressor)
    }

    /// The same Compressor with a `channels`-wide Source feeding its
    /// sidechain input.
    fn compressor_with_sidechain_source(channels: usize) -> (LogicalGraph, NodeId) {
        let mut graph = LogicalGraph::new();
        let source = graph.create_node(NodeKind::Source, channels).unwrap();
        let compressor = graph.create_node(NodeKind::Compressor, 2).unwrap();
        let out = graph.get_node(source).unwrap().outputs()[0].id();
        let sidechain = graph.get_node(compressor).unwrap().inputs()[1].id();
        graph
            .connect(out, sidechain, SendParams::default())
            .unwrap();
        (graph, compressor)
    }

    #[test]
    fn builtin_rows_keep_their_captions_and_an_unwired_sidechain_says_not_connected() {
        let (graph, compressor) = compressor();
        let node = graph.get_node(compressor).unwrap();
        assert_eq!(node.inputs().len(), 2, "main input plus the sidechain");
        assert_eq!(
            port_row(&graph, node, &node.inputs()[0], InputMark::Main),
            ("Input 1".to_string(), "2 ch".to_string())
        );
        assert_eq!(
            port_row(&graph, node, &node.outputs()[0], InputMark::Main),
            ("Output 1".to_string(), "2 ch".to_string())
        );
        assert_eq!(
            port_row(&graph, node, &node.inputs()[1], InputMark::Sidechain),
            ("Sidechain input".to_string(), "Not connected".to_string())
        );
    }

    #[test]
    fn a_wired_sidechain_reports_the_source_port_width() {
        for (channels, expected) in [(1, "1 ch"), (2, "2 ch")] {
            let (graph, compressor) = compressor_with_sidechain_source(channels);
            let node = graph.get_node(compressor).unwrap();
            assert_eq!(
                port_row(&graph, node, &node.inputs()[1], InputMark::Sidechain),
                ("Sidechain input".to_string(), expected.to_string())
            );
        }
    }

    #[test]
    fn an_unconfirmed_input_says_aux_input_and_stays_not_connected() {
        // The same port read as an unconfirmed extra input (design 27
        // R-8): it wires and reports like a sidechain input, it is just
        // not called one.
        let (graph, compressor) = compressor();
        let node = graph.get_node(compressor).unwrap();
        assert_eq!(
            port_row(&graph, node, &node.inputs()[1], InputMark::Aux),
            ("Aux input".to_string(), "Not connected".to_string())
        );
    }
}
