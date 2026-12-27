use gpui_kit::{Hsla, Window};

use crate::ui::inspector::headline;
use crate::ui::pages::graph::graph_canvas::{CanvasFrame, CurveSpec, curves};
use crate::ui::theme;
use crate::ui::widgets::plot;

/// A static curve thumbnail: baseline, the sampled curve, and a
/// center/threshold tick. The same math the detail window paints, at
/// card scale. The dynamics branch paints through the shared plotting
/// language with the card's tint. Work points live on the hot layer.
pub(super) fn paint_curve_thumb(
    frame: &CanvasFrame,
    bounds: gpui_kit::Bounds<f32>,
    spec: &CurveSpec,
    tint: Hsla,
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
                    theme::border::STRONG,
                    scale.max(0.75),
                    window,
                );
                plot::curve(
                    &plate,
                    samples,
                    domain,
                    theme::fg::PRIMARY.opacity(0.9),
                    plot::curve_width(scale),
                    window,
                );
            });
        }
        CurveSpec::Ducker(settings) => {
            headline::paint_ducker_plot(plot, settings, scale, window);
        }
        CurveSpec::Dynamics(curve) => {
            headline::paint_dynamics_plot(plot, *curve, tint, 3. * scale, scale, window);
        }
    }
}
