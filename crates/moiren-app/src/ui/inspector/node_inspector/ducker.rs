//! External-only Ducker controls. The graph owns the trigger connection;
//! unlike Gate, there is no source selector or ratio to configure.
//! The audition and filter switches and the three sidechain dials are the
//! shared ones every dynamics processor mounts (see [`super::sidechain`]).
use super::sidechain::{set_flag, switch};
use super::*;
use crate::service::{BuiltinParameter, DynamicsProcessor, SidechainParameter};
use crate::ui::inspector::dials::{DUCKER_DIALS, dial_bank, sidechain_dials};
use moiren_core::graph::{Node, NodeId};
use moiren_engine::processor::DuckerSettings;
use moiren_i18n::t;

/// Scale the detector and threshold marker together, including the full
/// threshold range. A missing observation has no fill, not a zero readout.
fn detector(level: Option<f32>, threshold: f64) -> Div {
    let fraction = |db: f32| ((db + 80.) / 80.).clamp(0., 1.);
    div()
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_1))
        .child(detail_mono(
            &t!("Detector level"),
            level.map_or_else(|| "—".into(), dbfs_text),
        ))
        .child(
            div()
                .relative()
                .w_full()
                .h(px(theme::SPACE_1_5))
                .bg(theme::border::STRONG)
                .when_some(level, |track, amplitude| {
                    track.child(
                        div()
                            .h_full()
                            .w(relative(fraction(20. * amplitude.log10())))
                            .bg(theme::signal::SIDECHAIN),
                    )
                })
                .child(
                    div()
                        .absolute()
                        .top(px(-theme::SPACE_0_5))
                        .left(relative(fraction(threshold as f32)))
                        .w(px(theme::HAIRLINE_W))
                        .h(px(theme::SPACE_1_5 + theme::SPACE_1))
                        .bg(theme::fg::PRIMARY),
                ),
        )
}

pub(super) fn controls(
    shell: &StudioShell,
    node: &Node,
    settings: &DuckerSettings,
    snapshot: &crate::service::AppSnapshot,
    cx: &Context<StudioShell>,
) -> Div {
    let id = node.id();
    let source = graph_canvas::ducker_trigger(&snapshot.graph, node);
    let state = shell.state.read(cx);
    let reduction = state.node_reductions.reading_db(id);
    let level = state.detector_levels.amplitude(id);
    let dials = DUCKER_DIALS.map(|p| Dial::Builtin(id, p));
    inspector_section_body()
        .child(switch(
            "ducker-bypass",
            t!("Bypass"),
            settings.bypass,
            move |enabled| GraphEdit::SetDuckerBypass { node: id, enabled },
            cx,
        ))
        .child(inspector_caption(t!("Y: Main target gain (dB)")))
        .child(headline::ducker_section(
            cx.entity(),
            *settings,
            id,
            shell.inspector.read(cx).plots.clone(),
        ))
        .child(inspector_caption(t!("X: Sidechain level (dBFS)")).text_right())
        .child(detail_mono(
            &t!("Gain reduction"),
            reduction.map_or_else(|| "—".into(), |db| format!("{db:.1} dB")),
        ))
        .child(dial_bank(shell, &dials[..2], cx))
        .child(dial_bank(shell, &dials[2..], cx))
        .child(detail(&t!("Sidechain input"), source))
        .child(detector(level, settings.threshold_db))
        .child(switch(
            "ducker-audition",
            t!("Audition sidechain"),
            settings.sidechain.audition,
            set_flag(id, DynamicsProcessor::Ducker, SidechainParameter::Audition),
            cx,
        ))
}

pub(super) fn advanced(
    shell: &StudioShell,
    id: NodeId,
    settings: &DuckerSettings,
    cx: &Context<StudioShell>,
) -> Div {
    let sidechain = &settings.sidechain;
    let [high_pass, low_pass, link] = sidechain_dials(id, DynamicsProcessor::Ducker);
    inspector_section_body()
        .child(dial_bank(
            shell,
            &[Dial::Builtin(id, BuiltinParameter::DuckerHysteresis), link],
            cx,
        ))
        .child(switch(
            "ducker-hpf",
            t!("High-pass"),
            sidechain.hpf_enabled,
            set_flag(
                id,
                DynamicsProcessor::Ducker,
                SidechainParameter::HpfEnabled,
            ),
            cx,
        ))
        .child(switch(
            "ducker-lpf",
            t!("Low-pass"),
            sidechain.lpf_enabled,
            set_flag(
                id,
                DynamicsProcessor::Ducker,
                SidechainParameter::LpfEnabled,
            ),
            cx,
        ))
        .child(dial_bank(shell, &[high_pass, low_pass], cx))
}
