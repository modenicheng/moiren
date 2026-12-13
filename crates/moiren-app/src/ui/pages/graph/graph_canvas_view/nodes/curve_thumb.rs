use gpui_kit::{Hsla, Window};

use crate::ui::pages::graph::graph_canvas::{CanvasFrame, CurveSpec, NodeLayout, curves};
use crate::ui::pages::graph::headline;
use crate::ui::theme;
use crate::ui::widgets::plot;

/// A static curve thumbnail: baseline, the sampled curve, and a
/// center/threshold tick. The same math the detail window paints, at
/// card scale. The dynamics branch paints through the shared plotting
/// language with the card's tint and, when a fresh reading exists, the
/// attenuation dot below the 1:1 line.
pub(super) fn paint_curve_thumb(
    frame: &CanvasFrame,
    bounds: gpui_kit::Bounds<f32>,
    spec: &CurveSpec,
    tint: Hsla,
    reduction_db: Option<f32>,
    scale: f32,
    window: &mut Window,
) {
    let plot = frame.window_rect(bounds);
    match spec {
        CurveSpec::Eq {
            settings,
            sample_rate,
        } => {
            let Some(plate) = plot::Plot::new(plot) else {
                return;
            };
            let span = curves::FREQUENCY_AXIS_HZ;
            let range = curves::EQ_SPAN_DB;
            let domain = plot::Domain::new(plot::XAxis::Log, span, (-range, range));
            let samples = curves::eq_response(settings, *sample_rate);
            plot::background(&plate, 3. * scale, window);
            plot::clip(&plate, window, |window| {
                plot::frequency_grid(&plate, span, scale.max(0.75), window);
                plot::hline(
                    &plate,
                    plate.y_of(0., -range, range),
                    theme::BORDER_STRONG,
                    scale.max(0.75),
                    window,
                );
                plot::curve(
                    &plate,
                    samples,
                    domain,
                    theme::TEXT.opacity(0.9),
                    plot::curve_width(scale),
                    window,
                );
            });
        }
        CurveSpec::Ducker(settings) => {
            headline::paint_ducker_plot(plot, settings, scale, window);
        }
        CurveSpec::Dynamics(curve) => {
            headline::paint_dynamics_plot(
                plot,
                *curve,
                tint,
                3. * scale,
                reduction_db,
                scale,
                window,
            );
        }
    }
}

/// The attenuation a dynamics card can show right now: a transfer curve
/// plus a fresh published reduction. `None` when the kind has no curve or
/// no reading has arrived — the dot is never placed from a substituted
/// zero. The marker is attenuation below the 1:1 line at the threshold
/// column, not a detector or input level, so a connected sidechain does
/// not invalidate it.
pub(in crate::ui) fn dynamics_attenuation(
    curve: Option<&CurveSpec>,
    reduction_db: Option<f32>,
) -> Option<(curves::DynamicsCurve, f32)> {
    let CurveSpec::Dynamics(curve) = curve? else {
        return None;
    };
    Some((*curve, reduction_db?))
}

/// Paint only the attenuation dot over the cached curve thumbnail. The hot
/// layer calls this every frame; the cached canvas strips the reduction
/// from its reading before painting, so a stale dot can never freeze on
/// the card.
pub(in crate::ui) fn paint_dynamics_attenuation(
    frame: &CanvasFrame,
    layout: &NodeLayout,
    curve: curves::DynamicsCurve,
    reduction_db: f32,
    tint: Hsla,
    window: &mut Window,
) {
    let Some(bounds) = layout.curve else {
        return;
    };
    headline::paint_dynamics_point(
        frame.window_rect(bounds),
        curve,
        reduction_db,
        tint,
        layout.scale,
        window,
    );
}

#[cfg(test)]
mod tests {
    // Import the units by name (crate guide: plain `#[test]` modules).
    use super::dynamics_attenuation;
    use crate::service::CompressorState;
    use crate::ui::pages::graph::graph_canvas::curves::{CurveSpec, DynamicsCurve};

    #[test]
    fn a_missing_reading_places_no_dot() {
        let spec = CurveSpec::Dynamics(DynamicsCurve::compressor(&CompressorState::default()));
        assert!(dynamics_attenuation(Some(&spec), None).is_none());
        assert!(dynamics_attenuation(None, Some(3.)).is_none());
    }

    #[test]
    fn a_measured_zero_is_data_and_sits_on_the_unity_line() {
        let spec = CurveSpec::Dynamics(DynamicsCurve::compressor(&CompressorState::default()));
        let (curve, reduction) = dynamics_attenuation(Some(&spec), Some(0.))
            .expect("a measured zero attenuation is still a reading");
        assert_eq!(reduction, 0.);
        let (input, output) = curve.attenuation_point_db(f64::from(reduction));
        assert_eq!(input, output);
    }

    #[test]
    fn a_fresh_reading_passes_through_with_its_curve() {
        let curve = DynamicsCurve::compressor(&CompressorState::default());
        let spec = CurveSpec::Dynamics(curve);
        let (_, reduction) = dynamics_attenuation(Some(&spec), Some(4.5)).expect("a fresh reading");
        assert_eq!(reduction, 4.5);
    }
}
