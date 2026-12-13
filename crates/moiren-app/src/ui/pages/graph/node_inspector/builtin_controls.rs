//! The builtin processor's controls section: one assembly function per
//! [`crate::service::BuiltinState`] variant, dispatched by
//! [`builtin_controls`]. The channel-mapper's matrix helpers travel with
//! their section. Continuous controls use the common inspector dial bank.

use moiren_i18n::t;

use super::*;
use crate::service::GraphEdit;
use moiren_core::graph::NodeKind;
use moiren_engine::{
    meter::MeterSettings, processor::ChannelMapperSettings, spectrum::SpectrumSettings,
};

use crate::service::BuiltinParameter::*;
use crate::ui::pages::inspector_dials::{Dial, dial_bank};

const MAX_MATRIX_EDITOR_CHANNELS: usize = 8;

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
                .child(dial_bank(
                    shell,
                    &crate::ui::pages::inspector_dials::EXPANDER_DIALS
                        .map(|p| Dial::Builtin(id, p)),
                    cx,
                ));
        }
        crate::service::BuiltinState::Gate(_) => {
            view = view.child(inspector_caption(t!("Gate"))).child(dial_bank(
                shell,
                &[
                    GateThreshold,
                    GateAttack,
                    GateRelease,
                    GateHold,
                    GateRange,
                    GateRatio,
                    GateKnee,
                ]
                .map(|p| Dial::Builtin(id, p)),
                cx,
            ));
        }
        crate::service::BuiltinState::Limiter(_) => {
            view = view
                .child(inspector_caption(t!("Limiter")))
                .child(dial_bank(
                    shell,
                    &[LimiterThreshold, LimiterRelease, LimiterInputGain]
                        .map(|p| Dial::Builtin(id, p)),
                    cx,
                ));
        }
        crate::service::BuiltinState::Delay(_) => {
            view = view.child(inspector_caption(t!("Delay"))).child(dial_bank(
                shell,
                &[DelayTime, DelayFeedback, DelayMix].map(|p| Dial::Builtin(id, p)),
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
        crate::service::BuiltinState::SpectrumAnalyzer(settings) => {
            view = spectrum_controls(view, id, settings, cx);
        }
        crate::service::BuiltinState::MediaPlaylist(settings) => {
            view = media_controls::buffer_row(view, id, settings, snapshot, cx);
        }
        crate::service::BuiltinState::None | crate::service::BuiltinState::Eq(_) => {}
    }
    // The recorder's observation is the session itself, shown above; meters
    // and analyzers still become available only with a live graph.
    if matches!(node.kind(), NodeKind::Meter | NodeKind::SpectrumAnalyzer) {
        view = view.child(label(t!(
            "Managed observation becomes available once the graph runs live."
        )));
    }
    view.into_any_element()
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
    if input_channels == 2 && output_channels == 2 {
        view = view.child(button("channel-map-swap", t!("Swap L/R")).on_click(edit(
            cx.entity(),
            GraphEdit::SetBuiltin {
                node: id,
                state: crate::service::BuiltinState::ChannelMapper(ChannelMapperSettings {
                    mapping: vec![1, 0],
                    matrix: Vec::new(),
                }),
            },
        )));
    }
    view =
        view.child(
            button("channel-map-identity", t!("Identity")).on_click(edit(
                cx.entity(),
                GraphEdit::SetBuiltin {
                    node: id,
                    state: crate::service::BuiltinState::ChannelMapper(
                        ChannelMapperSettings::default(),
                    ),
                },
            )),
        );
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
                    .flex()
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
                                .on_click(edit(cx.entity(), up)),
                            )
                            .child(detail("", format!("{value:+.2}")))
                            .child(
                                button(
                                    format!("channel-map-matrix-out-{output}-in-{input}-down"),
                                    "−",
                                )
                                .on_click(edit(cx.entity(), down)),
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
            button("meter-window", t!("Use 2048 frame window")).on_click(edit(
                cx.entity(),
                GraphEdit::SetBuiltin {
                    node: id,
                    state: crate::service::BuiltinState::Meter(MeterSettings {
                        window_frames: 2048,
                    }),
                },
            )),
        );
    view
}

fn spectrum_controls(
    mut view: Stateful<Div>,
    id: moiren_core::graph::NodeId,
    settings: &SpectrumSettings,
    cx: &Context<StudioShell>,
) -> Stateful<Div> {
    view = view
        .child(inspector_caption(t!("Spectrum analyzer")))
        .child(detail(&t!("FFT"), settings.fft_size.to_string()))
        .child(detail(&t!("Hop"), settings.hop_frames.to_string()))
        .child(
            div().flex().flex_wrap().gap(px(theme::SPACE_1)).children(
                SpectrumSettings::SELECTABLE_FFT_SIZES
                    .into_iter()
                    .filter_map(|size| {
                        let choice = SpectrumSettings::for_fft_size(size)?;
                        Some(
                            button(format!("spectrum-size-{size}"), size.to_string())
                                .variant(if settings.fft_size == size {
                                    ButtonVariant::Primary
                                } else {
                                    ButtonVariant::Secondary
                                })
                                .on_click(edit(
                                    cx.entity(),
                                    GraphEdit::SetBuiltin {
                                        node: id,
                                        state: crate::service::BuiltinState::SpectrumAnalyzer(
                                            choice,
                                        ),
                                    },
                                )),
                        )
                    }),
            ),
        )
        .child(label(t!(
            "Larger FFT sizes resolve finer frequencies but take longer to fill."
        )));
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
) -> GraphEdit {
    let mut matrix = matrix.to_vec();
    matrix[output][input] = (matrix[output][input] + delta).clamp(-1., 1.);
    GraphEdit::SetBuiltin {
        node,
        state: crate::service::BuiltinState::ChannelMapper(ChannelMapperSettings {
            mapping: Vec::new(),
            matrix,
        }),
    }
}
