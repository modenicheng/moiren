//! The builtin processor's controls section: one assembly function per
//! [`crate::service::BuiltinState`] variant, dispatched by
//! [`builtin_controls`]. The channel-mapper's matrix helpers travel with
//! their section. Continuous controls use the common inspector dial bank.

use moiren_i18n::t;

use super::*;
use crate::service::GraphEdit;
use moiren_core::graph::NodeKind;
use moiren_engine::{meter::MeterSettings, processor::ChannelMapperSettings};

use crate::ui::inspector::dials::{
    DELAY_DIALS, Dial, EXPANDER_DIALS, GATE_DIALS, LIMITER_DIALS, dial_bank,
};
use moiren_ui_kit::widgets::segmented::{Segment, SegmentedControl};

const MAX_MATRIX_EDITOR_CHANNELS: usize = 8;

/// The dial rows `builtin_controls` itself paints for `state`: the Expander,
/// Gate, Limiter and Delay banks, all from the shared per-family lists.
/// Other states place their dials elsewhere — the Ducker in its controls
/// section, the Compressor in `sections::compressor_section` — so this yields
/// no rows for them.
pub(crate) fn dials_for_state(
    id: moiren_core::graph::NodeId,
    state: &crate::service::BuiltinState,
) -> Vec<Dial> {
    let parameters: &[crate::service::BuiltinParameter] = match state {
        crate::service::BuiltinState::Expander(_) => &EXPANDER_DIALS,
        crate::service::BuiltinState::Gate(_) => &GATE_DIALS,
        crate::service::BuiltinState::Limiter(_) => &LIMITER_DIALS,
        crate::service::BuiltinState::Delay(_) => &DELAY_DIALS,
        _ => &[],
    };
    parameters
        .iter()
        .map(|parameter| Dial::Builtin(id, *parameter))
        .collect()
}

pub(super) fn builtin_controls(
    id: moiren_core::graph::NodeId,
    node: &moiren_core::graph::Node,
    state: &crate::service::BuiltinState,
    snapshot: &crate::service::AppSnapshot,
    shell: &StudioShell,
    cx: &Context<StudioShell>,
) -> AnyElement {
    let mut view = div()
        .id("builtin-controls")
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_2));
    match state {
        crate::service::BuiltinState::Ducker(settings) => {
            view = view.child(ducker::controls(shell, node, settings, snapshot, cx));
        }
        crate::service::BuiltinState::Expander(_) => {
            view = view
                .child(inspector_caption(t!("Expander")))
                .child(dial_bank(shell, &dials_for_state(id, state), cx));
        }
        crate::service::BuiltinState::Gate(settings) => {
            view = view.child(inspector_caption(t!("Gate"))).child(dial_bank(
                shell,
                &dials_for_state(id, state),
                cx,
            ));
            // Duck (invert) mode (design 27 §4.4.2): a boolean edit like the
            // strip's Mono/Swap, so it rides the realtime channel and the
            // candidate stays a plain `GateSettings.duck` (R-at).
            view = view
                .child(sidechain::switch(
                    "gate-duck",
                    t!("Duck"),
                    settings.duck,
                    move |enabled| GraphEdit::SetGateDuck { node: id, enabled },
                    cx,
                ))
                .child(label(t!(
                    "Attenuates while the detector is open instead of while it is closed"
                )));
        }
        crate::service::BuiltinState::Limiter(_) => {
            view = view
                .child(inspector_caption(t!("Limiter")))
                .child(dial_bank(shell, &dials_for_state(id, state), cx));
        }
        crate::service::BuiltinState::Delay(_) => {
            view = view.child(inspector_caption(t!("Delay"))).child(dial_bank(
                shell,
                &dials_for_state(id, state),
                cx,
            ));
        }
        crate::service::BuiltinState::ChannelMapper(settings) => {
            view = channel_mapper_controls(view, id, node, settings, cx);
        }
        crate::service::BuiltinState::Recorder(settings) => {
            view = recorder_controls::controls(view, node, settings, snapshot, shell, cx);
        }
        crate::service::BuiltinState::Meter(settings) => {
            view = meter_controls(view, id, settings, cx);
        }
        crate::service::BuiltinState::MediaPlaylist(settings) => {
            view = media_controls::buffer_row(view, id, settings, snapshot, cx);
        }
        crate::service::BuiltinState::None
        | crate::service::BuiltinState::Eq(_)
        | crate::service::BuiltinState::SpectrumAnalyzer(_) => {}
    }
    // The recorder's observation is the session itself, shown above; meters
    // and analyzers still become available only with a live graph.
    if matches!(node.kind(), NodeKind::Meter | NodeKind::SpectrumAnalyzer)
        && snapshot.phase != crate::service::SessionPhase::Running
    {
        view = view.child(label(t!(
            "Managed observation becomes available once the graph runs live."
        )));
    }
    view.into_any_element()
}

fn edit_if_some(
    this: Entity<StudioShell>,
    next: Option<GraphEdit>,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) {
    move |_, _, cx| {
        let Some(edit) = next.clone() else {
            return;
        };
        this.update(cx, |shell, cx| {
            shell
                .state
                .update(cx, |state, _| state.dispatch(AppRequest::EditGraph(edit)));
            cx.notify();
        });
    }
}

fn channel_map_swap_edit(
    node: moiren_core::graph::NodeId,
    settings: &ChannelMapperSettings,
) -> Option<GraphEdit> {
    if settings.matrix.is_empty() && settings.mapping == [1, 0] {
        return None;
    }
    Some(GraphEdit::SetBuiltin {
        node,
        state: crate::service::BuiltinState::ChannelMapper(ChannelMapperSettings {
            mapping: vec![1, 0],
            matrix: Vec::new(),
        }),
    })
}

fn channel_map_identity_edit(
    node: moiren_core::graph::NodeId,
    settings: &ChannelMapperSettings,
) -> Option<GraphEdit> {
    if settings.mapping.is_empty() && settings.matrix.is_empty() {
        return None;
    }
    Some(GraphEdit::SetBuiltin {
        node,
        state: crate::service::BuiltinState::ChannelMapper(ChannelMapperSettings::default()),
    })
}

fn meter_window_edit(
    node: moiren_core::graph::NodeId,
    settings: &MeterSettings,
    window_frames: usize,
) -> Option<GraphEdit> {
    if settings.window_frames == window_frames {
        return None;
    }
    Some(GraphEdit::SetBuiltin {
        node,
        state: crate::service::BuiltinState::Meter(MeterSettings { window_frames }),
    })
}

fn channel_mapper_controls(
    mut view: Stateful<Div>,
    id: moiren_core::graph::NodeId,
    node: &moiren_core::graph::Node,
    settings: &ChannelMapperSettings,
    cx: &Context<StudioShell>,
) -> Stateful<Div> {
    let mapping = if settings.mapping.is_empty() && settings.matrix.is_empty() {
        t!("Identity routing")
    } else if !settings.matrix.is_empty() {
        t!("Weighted matrix")
    } else {
        t!("Explicit channel map")
    };
    view = view
        .child(inspector_caption(t!("Channel mapper")))
        .child(detail(&t!("Mode"), mapping))
        .child(label(t!("Static routing is prepared before audio starts.")));
    let input_channels = node.inputs().first().map_or(0, |port| port.channels());
    let output_channels = node.channels();
    let mut mode_group = SegmentedControl::new("channel-map-mode");
    if input_channels == 2 && output_channels == 2 {
        let swap_edit = channel_map_swap_edit(id, settings);
        let selected = swap_edit.is_none();
        mode_group = mode_group.item(
            Segment::new(
                t!("Swap L/R"),
                selected,
                edit_if_some(cx.entity(), swap_edit),
            )
            .id("channel-map-swap"),
        );
    }
    let identity_edit = channel_map_identity_edit(id, settings);
    let identity_selected = identity_edit.is_none();
    mode_group = mode_group.item(
        Segment::new(
            t!("Identity"),
            identity_selected,
            edit_if_some(cx.entity(), identity_edit),
        )
        .id("channel-map-identity"),
    );
    view = view.child(mode_group);
    if input_channels <= MAX_MATRIX_EDITOR_CHANNELS && output_channels <= MAX_MATRIX_EDITOR_CHANNELS
    {
        let matrix = channel_mapper_matrix(settings, input_channels, output_channels);
        if settings.matrix.is_empty() {
            view = view.child(
                button("channel-map-edit-matrix", t!("Edit weighted matrix")).on_click(edit(
                    cx.entity(),
                    GraphEdit::SetBuiltin {
                        node: id,
                        state: crate::service::BuiltinState::ChannelMapper(ChannelMapperSettings {
                            mapping: Vec::new(),
                            matrix: matrix.clone(),
                        }),
                    },
                )),
            );
        } else {
            view = view
                .child(inspector_caption(t!("Weight matrix")))
                .child(detail(
                    &t!("Layout"),
                    t!(
                        "%{outputs} outputs x %{inputs} inputs",
                        outputs = output_channels,
                        inputs = input_channels
                    ),
                ))
                .child(label(t!(
                    "Adjust one output row at a time. Values are clamped to -1..1."
                )));
            for output in 0..output_channels {
                let mut row = div()
                    .id(format!("channel-map-matrix-row-{output}"))
                    .w_full()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(theme::SPACE_1));
                row = row.child(label(t!("Out %{index}", index = output + 1)));
                for input in 0..input_channels {
                    let value = matrix[output][input];
                    let down = matrix_cell_edit(id, &matrix, output, input, -0.25);
                    let up = matrix_cell_edit(id, &matrix, output, input, 0.25);
                    row = row.child(
                        div()
                            .id(format!("channel-map-matrix-cell-{output}-{input}"))
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(theme::SPACE_0_5))
                            .child(label(t!("In %{index}", index = input + 1)))
                            .child(
                                button(
                                    format!("channel-map-matrix-out-{output}-in-{input}-up"),
                                    "+",
                                )
                                .on_click(edit_if_some(cx.entity(), up)),
                            )
                            .child(mono_readout(format!("{value:+.2}")))
                            .child(
                                button(
                                    format!("channel-map-matrix-out-{output}-in-{input}-down"),
                                    "−",
                                )
                                .on_click(edit_if_some(cx.entity(), down)),
                            ),
                    );
                }
                view = view.child(row);
            }
        }
    } else {
        view = view.child(label(
            t!("Matrix editor is limited to 8 input and output channels; use a project file for larger layouts."),
        ));
    }
    view
}

fn meter_controls(
    mut view: Stateful<Div>,
    id: moiren_core::graph::NodeId,
    settings: &MeterSettings,
    cx: &Context<StudioShell>,
) -> Stateful<Div> {
    view = view
        .child(inspector_caption(t!("Level meter")))
        .child(detail(
            &t!("Window"),
            t!("%{frames} frames", frames = settings.window_frames).to_string(),
        ))
        .child(
            button("meter-window", t!("Use 2048 frame window")).on_click(edit_if_some(
                cx.entity(),
                meter_window_edit(id, settings, 2048),
            )),
        );
    view
}

fn channel_mapper_matrix(
    settings: &ChannelMapperSettings,
    input_channels: usize,
    output_channels: usize,
) -> Vec<Vec<f64>> {
    if !settings.matrix.is_empty() {
        return settings.matrix.clone();
    }
    (0..output_channels)
        .map(|output| {
            let source = settings.mapping.get(output).copied().unwrap_or(output);
            (0..input_channels)
                .map(|input| f64::from((input == source) as u8))
                .collect()
        })
        .collect()
}

fn matrix_cell_edit(
    node: moiren_core::graph::NodeId,
    matrix: &[Vec<f64>],
    output: usize,
    input: usize,
    delta: f64,
) -> Option<GraphEdit> {
    let prev = matrix[output][input];
    let next = (prev + delta).clamp(-1., 1.);
    if (next - prev).abs() <= f64::EPSILON {
        return None;
    }
    let mut matrix = matrix.to_vec();
    matrix[output][input] = next;
    Some(GraphEdit::SetBuiltin {
        node,
        state: crate::service::BuiltinState::ChannelMapper(ChannelMapperSettings {
            mapping: Vec::new(),
            matrix,
        }),
    })
}

#[cfg(test)]
mod tests {
    // No `use super::*`: the pages prelude re-exports gpui's `test` attribute
    // macro, so under that glob the plain `#[test]` below would expand into
    // itself until the recursion limit.
    use super::dials_for_state;
    use crate::service::{BuiltinParameter, BuiltinState, DynamicsProcessor};
    use crate::ui::inspector::dials::{
        DUCKER_DIALS, Dial, OpenDialGroups, builtin_dial_rows, sidechain_dials,
    };
    use moiren_core::graph::{LogicalGraph, NodeId, NodeKind};
    use std::collections::BTreeSet;

    fn set(dials: impl IntoIterator<Item = Dial>) -> BTreeSet<Dial> {
        dials.into_iter().collect()
    }

    fn test_id() -> NodeId {
        LogicalGraph::new()
            .create_node(NodeKind::Gain, 2)
            .expect("a test node id")
    }

    /// The Ducker's render rows: `ducker::controls` paints `DUCKER_DIALS` and
    /// `ducker::advanced` adds the hysteresis and three sidechain dials while
    /// the sidebar's Advanced section is open. The Ducker mounts no Sidechain
    /// section, so `sidechain` changes nothing for it.
    fn ducker_dials(id: NodeId, advanced: bool) -> Vec<Dial> {
        let mut dials: Vec<Dial> = DUCKER_DIALS
            .iter()
            .map(|parameter| Dial::Builtin(id, *parameter))
            .collect();
        if advanced {
            dials.push(Dial::Builtin(id, BuiltinParameter::DuckerHysteresis));
            dials.extend(sidechain_dials(id, DynamicsProcessor::Ducker));
        }
        dials
    }

    /// The render-side enumeration for `state`: `builtin_controls` for
    /// Expander/Gate/Limiter/Delay, the Ducker's own controls for the Ducker,
    /// and nothing here for states whose controls have no dial bank. The
    /// sidechain section (`sidechain::section`) adds the three shared
    /// sidechain dials to the Expander, Gate and Limiter while it is open.
    /// The Compressor has no `BuiltinState` variant, so the NodeKind table
    /// below compares it through `sections::compressor_dials` instead.
    fn render_side_dials(id: NodeId, state: &BuiltinState, sidechain: bool) -> BTreeSet<Dial> {
        match state {
            BuiltinState::Ducker(_) => set(ducker_dials(id, false)),
            BuiltinState::Expander(_) | BuiltinState::Gate(_) | BuiltinState::Limiter(_)
                if sidechain =>
            {
                let processor = DynamicsProcessor::of_kind(match state {
                    BuiltinState::Expander(_) => NodeKind::Expander,
                    BuiltinState::Gate(_) => NodeKind::Gate,
                    _ => NodeKind::Limiter,
                })
                .expect("a sidechain kind");
                set(dials_for_state(id, state)
                    .into_iter()
                    .chain(sidechain_dials(id, processor)))
            }
            BuiltinState::Expander(_)
            | BuiltinState::Gate(_)
            | BuiltinState::Limiter(_)
            | BuiltinState::Delay(_) => set(dials_for_state(id, state)),
            _ => BTreeSet::new(),
        }
    }

    /// Every BuiltinState and NodeKind variant must enumerate the same dials
    /// on the render side as the sync rows reserve slots for. Comparison is
    /// by set, not order: `CompressorParameter::ALL` and the controls' layout
    /// order are not required to agree, only the membership must.
    #[test]
    fn builtin_dial_sets_match_the_sync_rows_for_every_kind_and_state() {
        let id = test_id();
        // The closed NodeKind list: a new variant has to be classified here
        // as well as in the production matches.
        let kinds = [
            NodeKind::Source,
            NodeKind::Sink,
            NodeKind::Gain,
            NodeKind::Compressor,
            NodeKind::Eq,
            NodeKind::Gate,
            NodeKind::Ducker,
            NodeKind::Expander,
            NodeKind::Limiter,
            NodeKind::Delay,
            NodeKind::Bus,
            NodeKind::Pan,
            NodeKind::ChannelMapper,
            NodeKind::ChannelSplitter,
            NodeKind::Recorder,
            NodeKind::MediaPlaylist,
            NodeKind::Meter,
            NodeKind::SpectrumAnalyzer,
            NodeKind::Plugin,
        ];
        for kind in kinds {
            let closed = set(builtin_dial_rows(id, kind, OpenDialGroups::default()));
            let open = set(builtin_dial_rows(
                id,
                kind,
                OpenDialGroups {
                    sidechain: true,
                    ..OpenDialGroups::default()
                },
            ));
            let (render_closed, render_open) = if kind == NodeKind::Compressor {
                let base = set(super::super::sections::compressor_dials(id));
                let with_sidechain = set(base
                    .iter()
                    .copied()
                    .chain(sidechain_dials(id, DynamicsProcessor::Compressor)));
                (base, with_sidechain)
            } else {
                let state = BuiltinState::for_kind(kind);
                (
                    render_side_dials(id, &state, false),
                    render_side_dials(id, &state, true),
                )
            };
            assert_eq!(
                render_closed, closed,
                "{kind:?}: render and sync dial sets differ with the sidechain section closed"
            );
            assert_eq!(
                render_open, open,
                "{kind:?}: render and sync dial sets differ with the sidechain section open"
            );
        }

        // Every BuiltinState variant (all twelve come out of `for_kind`
        // across the kinds above): the state's render-side rows equal the
        // sync rows of the node kind it belongs to.
        let states = [
            BuiltinState::for_kind(NodeKind::Gain),
            BuiltinState::for_kind(NodeKind::Eq),
            BuiltinState::for_kind(NodeKind::Gate),
            BuiltinState::for_kind(NodeKind::Expander),
            BuiltinState::for_kind(NodeKind::Ducker),
            BuiltinState::for_kind(NodeKind::Limiter),
            BuiltinState::for_kind(NodeKind::Delay),
            BuiltinState::for_kind(NodeKind::ChannelMapper),
            BuiltinState::for_kind(NodeKind::Recorder),
            BuiltinState::for_kind(NodeKind::Meter),
            BuiltinState::for_kind(NodeKind::SpectrumAnalyzer),
            BuiltinState::for_kind(NodeKind::MediaPlaylist),
        ];
        for state in &states {
            let kind = match state {
                BuiltinState::Ducker(_) => NodeKind::Ducker,
                BuiltinState::Expander(_) => NodeKind::Expander,
                BuiltinState::Gate(_) => NodeKind::Gate,
                BuiltinState::Limiter(_) => NodeKind::Limiter,
                BuiltinState::Delay(_) => NodeKind::Delay,
                BuiltinState::Eq(_) => NodeKind::Eq,
                BuiltinState::ChannelMapper(_) => NodeKind::ChannelMapper,
                BuiltinState::Recorder(_) => NodeKind::Recorder,
                BuiltinState::Meter(_) => NodeKind::Meter,
                BuiltinState::SpectrumAnalyzer(_) => NodeKind::SpectrumAnalyzer,
                BuiltinState::MediaPlaylist(_) => NodeKind::MediaPlaylist,
                BuiltinState::None => NodeKind::Gain,
            };
            assert_eq!(
                render_side_dials(id, state, true),
                set(builtin_dial_rows(
                    id,
                    kind,
                    OpenDialGroups {
                        sidechain: true,
                        ..OpenDialGroups::default()
                    }
                )),
                "{state:?}: render and sync dial sets differ with the sidechain section open"
            );
            // The same state with the sidechain section closed: the three
            // shared dials leave both sides together (the Ducker's live in
            // its Advanced group, so for it `closed` is the baseline).
            assert_eq!(
                render_side_dials(id, state, false),
                set(builtin_dial_rows(id, kind, OpenDialGroups::default())),
                "{state:?}: render and sync dial sets differ with the sidechain section closed"
            );
        }

        // The Ducker's open Advanced section reserves its extra rows too.
        assert_eq!(
            set(builtin_dial_rows(
                id,
                NodeKind::Ducker,
                OpenDialGroups {
                    ducker_advanced: true,
                    ..OpenDialGroups::default()
                }
            )),
            set(ducker_dials(id, true)),
            "Ducker advanced dial set"
        );
    }

    #[test]
    fn repeated_builtin_choices_and_clamped_matrix_steps_skip_edits() {
        use super::{
            channel_map_identity_edit, channel_map_swap_edit, matrix_cell_edit, meter_window_edit,
        };
        use moiren_engine::{meter::MeterSettings, processor::ChannelMapperSettings};

        let id = test_id();
        let identity = ChannelMapperSettings::default();
        assert!(channel_map_identity_edit(id, &identity).is_none());
        assert!(channel_map_swap_edit(id, &identity).is_some());

        let swap = ChannelMapperSettings {
            mapping: vec![1, 0],
            matrix: Vec::new(),
        };
        assert!(channel_map_swap_edit(id, &swap).is_none());
        assert!(channel_map_identity_edit(id, &swap).is_some());

        let meter = MeterSettings {
            window_frames: 2048,
        };
        assert!(meter_window_edit(id, &meter, 2048).is_none());
        assert!(meter_window_edit(id, &meter, 1024).is_some());

        let matrix = vec![vec![1.0, -1.0]];
        assert!(matrix_cell_edit(id, &matrix, 0, 0, 0.25).is_none());
        assert!(matrix_cell_edit(id, &matrix, 0, 1, -0.25).is_none());
        assert!(matrix_cell_edit(id, &matrix, 0, 0, -0.25).is_some());
    }
}
