//! Dynamics transfer curves and fixed-depth ducker time envelope.

use super::graph_canvas::curves::{DynamicsCurve, clip_plot_segment};
use super::*;
use crate::ui::theme;
use gpui_kit::{AnyElement, Bounds, Pixels, Window, canvas, point, px};

pub(crate) const DYNAMICS_INSPECTOR_HEIGHT: f32 = 180.;

fn host(height: f32) -> gpui_kit::Div {
    div().flex_none().h(px(height))
}

pub(crate) fn dynamics_section(
    kind: moiren_core::graph::NodeKind,
    entry: &crate::service::GraphNodeState,
    height: f32,
) -> AnyElement {
    let curve =
        match kind {
            moiren_core::graph::NodeKind::Expander => {
                entry.builtin.expander().map(DynamicsCurve::expander)
            }
            moiren_core::graph::NodeKind::Gate => entry
                .builtin
                .gate()
                .map(crate::ui::pages::graph::graph_canvas::curves::DynamicsCurve::gate),
            moiren_core::graph::NodeKind::Limiter => entry
                .builtin
                .limiter()
                .map(crate::ui::pages::graph::graph_canvas::curves::DynamicsCurve::limiter),
            _ => Some(
                crate::ui::pages::graph::graph_canvas::curves::DynamicsCurve::compressor(
                    &entry.compressor,
                ),
            ),
        }
        .unwrap_or_else(|| {
            crate::ui::pages::graph::graph_canvas::curves::DynamicsCurve::compressor(
                &Default::default(),
            )
        });
    plot_section(height, move |bounds, window| {
        paint_dynamics_plot(bounds, curve, 1., window)
    })
}

pub(super) fn ducker_section(settings: moiren_engine::processor::DuckerSettings) -> AnyElement {
    plot_section(DYNAMICS_INSPECTOR_HEIGHT * 0.5, move |bounds, window| {
        paint_ducker_plot(bounds, &settings, 1., window)
    })
}

fn plot_section(height: f32, paint: impl Fn(Bounds<Pixels>, &mut Window) + 'static) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .flex_none()
        .child(
            host(height)
                .id("dynamics-curve")
                .m(px(theme::SPACE_3))
                .rounded(px(theme::RADIUS_MD))
                .bg(theme::WINDOW_BG)
                .gpui_test_observe()
                .child(
                    canvas(
                        move |bounds, _, _| bounds,
                        move |bounds, _, window, _| {
                            paint(bounds, window);
                        },
                    )
                    .size_full(),
                ),
        )
        .into_any_element()
}

/// A reference trigger long enough to reach full depth, then a quiet tail.
/// The horizontal interval ratios are in milliseconds; the vertical scale is
/// linear in dB, matching the processor's ramps. This is not live telemetry.
fn ducker_envelope(s: &moiren_engine::processor::DuckerSettings) -> [(f32, f32); 7] {
    let start = 100.;
    let down = start + s.attack_ms;
    let quiet = down + 300.;
    let release = quiet + s.hold_ms;
    let recovered = release + s.release_ms;
    let total = recovered + 100.;
    let depth = s.depth_db / 60.;
    [
        (0., 0.),
        (start, 0.),
        (down, depth),
        (quiet, depth),
        (release, depth),
        (recovered, 0.),
        (total, 0.),
    ]
    .map(|(time, amount)| ((time / total) as f32, amount as f32))
}

pub(super) fn paint_ducker_plot(
    bounds: Bounds<Pixels>,
    settings: &moiren_engine::processor::DuckerSettings,
    scale: f32,
    window: &mut Window,
) {
    let points = ducker_envelope(settings);
    let inset = px(scale);
    let width = (bounds.size.width - inset * 2.).max(px(0.));
    let height = (bounds.size.height - inset * 2.).max(px(0.));
    let position =
        |(x, y): (f32, f32)| bounds.origin + point(inset + width * x, inset + height * y);
    let mut stroke = |samples: &[(f32, f32)], color, thickness| {
        let mut path = gpui_kit::PathBuilder::stroke(px(scale * thickness));
        path.move_to(position(samples[0]));
        for sample in &samples[1..] {
            path.line_to(position(*sample));
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, color);
        }
    };
    for y in [0.1, 0.5, 0.9] {
        stroke(&[(0., y), (1., y)], theme::HAIRLINE, 1.);
    }
    for (x, _) in [points[1], points[3], points[4]] {
        stroke(&[(x, 0.), (x, 1.)], theme::BORDER_STRONG, 1.);
    }
    stroke(
        &[(points[1].0, 0.), (points[3].0, 0.)],
        theme::SIDECHAIN_ACTIVE,
        1.5,
    );
    stroke(
        &points.map(|(x, y)| (x, 0.1 + 0.8 * y)),
        theme::WARNING,
        1.5,
    );
}

/// The static transfer curve at detail scale: unity reference, the
/// curve, and a threshold tick.
pub(super) fn paint_dynamics_plot(
    bounds: Bounds<Pixels>,
    curve: DynamicsCurve,
    scale: f32,
    window: &mut Window,
) {
    let (min, max) = curve.plot_range();
    let normalize = |db: f64| ((db - min) / (max - min)) as f32;
    // Inset by half a stroke so even the caps stay inside the plot bounds.
    let inset = px(scale);
    let width = (bounds.size.width - inset * 2.).max(px(0.));
    let height = (bounds.size.height - inset * 2.).max(px(0.));
    let position = |(input, output)| {
        bounds.origin
            + point(
                inset + width * normalize(input),
                inset + height * (1.0 - normalize(output)),
            )
    };
    let line = |from, to, color, window: &mut Window| {
        let mut builder = gpui_kit::PathBuilder::stroke(px(scale));
        builder.move_to(position(from));
        builder.line_to(position(to));
        if let Ok(path) = builder.build() {
            window.paint_path(path, color);
        }
    };
    line((min, min), (max, max), theme::HAIRLINE, window);
    let threshold = curve.input_threshold_db();
    if (min..=max).contains(&threshold) {
        line(
            (threshold, min),
            (threshold, max),
            theme::BORDER_STRONG,
            window,
        );
    }
    let mut builder = gpui_kit::PathBuilder::stroke(px(1.5 * scale));
    let mut last = None;
    for pair in curve.plot_points(min, max, 64).windows(2) {
        if let Some((from, to)) = clip_plot_segment(pair[0], pair[1], min, max) {
            if Some(from) != last {
                builder.move_to(position(from));
            }
            builder.line_to(position(to));
            last = Some(to);
        } else {
            last = None;
        }
    }
    if let Ok(path) = builder.build() {
        window.paint_path(path, theme::TRACK_FILL);
    }
}

#[cfg(test)]
mod tests {
    use super::ducker_envelope;
    use moiren_engine::processor::DuckerSettings;

    #[test]
    fn ducker_envelope_holds_full_depth_before_releasing() {
        let s = DuckerSettings::default();
        let p = ducker_envelope(&s);
        assert_eq!(p[0], (0., 0.));
        assert_eq!(p[6], (1., 0.));
        assert!(p.windows(2).all(|pair| pair[0].0 < pair[1].0));
        for (_, amount) in &p[2..=4] {
            assert_eq!(*amount, s.depth_db as f32 / 60.);
        }
        let hold_over_release = (p[4].0 - p[3].0) / (p[5].0 - p[4].0);
        assert!((hold_over_release - (s.hold_ms / s.release_ms) as f32).abs() < 1e-5);
        let zero = ducker_envelope(&DuckerSettings {
            attack_ms: 0.,
            hold_ms: 0.,
            depth_db: 0.,
            ..s
        });
        assert!(zero.iter().all(|(_, y)| *y == 0.));
        assert_eq!(zero[1], zero[2]);
        assert_eq!(zero[3], zero[4]);
    }
}
