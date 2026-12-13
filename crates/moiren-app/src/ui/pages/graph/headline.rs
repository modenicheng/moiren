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
    plot_section(DYNAMICS_INSPECTOR_HEIGHT, move |bounds, window| {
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

/// The static transfer curve at detail scale: unity reference, the
/// curve, and a threshold tick.
pub(super) fn paint_dynamics_plot(
    bounds: Bounds<Pixels>,
    curve: DynamicsCurve,
    scale: f32,
    window: &mut Window,
) {
    let (min, max) = curve.plot_range();
    let points = curve.plot_points(min, max, 64);
    paint_transfer(
        bounds,
        (min, max),
        curve.input_threshold_db(),
        (min, max),
        &points,
        scale,
        window,
    );
}

/// Rising sidechain levels switch the main gain from unity to the fixed
/// attenuation. Hold, hysteresis and ramps affect runtime, not this target.
fn ducker_step(settings: &moiren_engine::processor::DuckerSettings) -> [(f64, f64); 4] {
    let threshold = settings.threshold_db;
    let gain = -settings.depth_db;
    [
        (DUCKER_RANGE.0, 0.),
        (threshold, 0.),
        (threshold, gain),
        (DUCKER_RANGE.1, gain),
    ]
}

// Fixed axes leave a little headroom on both sides of the -80..0 dBFS
// threshold domain. Changing a parameter never rescales the plot.
const DUCKER_RANGE: (f64, f64) = (-86., 6.);

pub(super) fn paint_ducker_plot(
    bounds: Bounds<Pixels>,
    settings: &moiren_engine::processor::DuckerSettings,
    scale: f32,
    window: &mut Window,
) {
    paint_transfer(
        bounds,
        DUCKER_RANGE,
        settings.threshold_db,
        (0., 0.),
        &ducker_step(settings),
        scale,
        window,
    );
}

fn paint_transfer(
    bounds: Bounds<Pixels>,
    (min, max): (f64, f64),
    threshold: f64,
    (reference_start, reference_end): (f64, f64),
    points: &[(f64, f64)],
    scale: f32,
    window: &mut Window,
) {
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

    line(
        (min, reference_start),
        (max, reference_end),
        theme::HAIRLINE,
        window,
    );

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
    for pair in points.windows(2) {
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
    use super::{DUCKER_RANGE, clip_plot_segment, ducker_step};
    use moiren_engine::processor::DuckerSettings;

    #[test]
    fn ducker_threshold_moves_the_step_and_depth_sets_the_target_gain() {
        let settings = DuckerSettings::default();
        let (min, max) = DUCKER_RANGE;
        assert_eq!(
            ducker_step(&settings),
            [(min, 0.), (-32., 0.), (-32., -12.), (max, -12.)]
        );
        let moved = DuckerSettings {
            threshold_db: -54.,
            ..settings
        };
        assert_eq!(
            ducker_step(&moved),
            [(min, 0.), (-54., 0.), (-54., -12.), (max, -12.)]
        );
        let deeper = DuckerSettings {
            depth_db: 27.,
            ..moved
        };
        assert_eq!(
            ducker_step(&deeper),
            [(min, 0.), (-54., 0.), (-54., -27.), (max, -27.)]
        );
        let timing = DuckerSettings {
            attack_ms: 0.,
            hold_ms: 0.,
            release_ms: 10.,
            hysteresis_db: 0.,
            ..deeper
        };
        assert_eq!(ducker_step(&timing), ducker_step(&deeper));
    }

    #[test]
    fn ducker_extremes_fit_the_fixed_plot_and_zero_depth_stays_flat() {
        let (min, max) = DUCKER_RANGE;
        for threshold_db in [-80., 0.] {
            let settings = DuckerSettings {
                threshold_db,
                depth_db: 60.,
                ..Default::default()
            };
            for pair in ducker_step(&settings).windows(2) {
                assert_eq!(
                    clip_plot_segment(pair[0], pair[1], min, max),
                    Some((pair[0], pair[1]))
                );
            }
            let flat = DuckerSettings {
                depth_db: 0.,
                ..settings
            };
            assert!(ducker_step(&flat).iter().all(|point| point.1 == 0.));
        }
    }
}
