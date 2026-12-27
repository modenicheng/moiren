use gpui_kit::{App, Bounds, Hsla, point, px, size};

use crate::ui::monitoring::{SPECTRUM_FLOOR_DB, SpectrumCurve};
use crate::ui::pages::graph::graph_canvas::{CanvasFrame, NodeLayout, curves::FREQUENCY_AXIS_HZ};
use crate::ui::theme;
use crate::ui::widgets::plot::{self, Plot};

use super::shared::{Paint, paint_anchored_text};

/// The spectrum analyzer's body: a log-frequency / dBFS plot with its axis
/// furniture and the live curve, painted whole by the cached canvas (one
/// snapshot per rebuild) and by the hot layer (every frame), the way the
/// meter bars are. The axis stays aligned with EQ even as the sample
/// rate changes or the last window goes stale. Frequency grid
/// lines sit logarithmically, like graph paper — strong at each power of
/// ten, faint at every integer step inside the decade — and every 24 dB;
/// the curve fills down to the floor under a stroke in the card's tint.
/// The plate, clip, rules and curve all come from the shared plotting
/// language so the analyzer reads like every other graph plot.
pub(in crate::ui) fn paint_spectrum_body(
    frame: &CanvasFrame,
    layout: &NodeLayout,
    detail: &str,
    tint: Hsla,
    curve: Option<SpectrumCurve<'_>>,
    paint: Paint<'_>,
    cx: &mut App,
) {
    let Paint { shapes, window } = paint;
    let Some(bounds) = layout.spectrum else {
        return;
    };
    let scale = layout.scale;
    let plate = frame.window_rect(bounds);
    let Some(plate_plot) = Plot::new(plate) else {
        return;
    };
    plot::background(&plate_plot, 3. * scale, window);
    // 0 dBFS sits a hair under the top edge; the floor is the plate bottom.
    let headroom = 2. * scale;
    let Some(plot) = Plot::new(Bounds {
        origin: plate.origin + point(px(0.), px(headroom)),
        size: size(
            plate.size.width,
            (plate.size.height - px(headroom)).max(px(0.)),
        ),
    }) else {
        return;
    };
    let (lo_hz, hi_hz) = FREQUENCY_AXIS_HZ;
    let floor = f64::from(SPECTRUM_FLOOR_DB);
    let stroke = scale.max(0.75);
    plot::clip(&plot, window, |window| {
        for db in [-24., -48., -72.] {
            let y = plot.y_of(db, floor, 0.);
            plot::hline(&plot, y, theme::border::HAIRLINE, stroke, window);
        }
        plot::frequency_grid(&plot, (lo_hz, hi_hz), stroke, window);
        if let Some(curve) = curve {
            plot::spectrum(&plot, FREQUENCY_AXIS_HZ, curve, tint, scale, window);
        }
        // Decade labels along the floor, the FFT detail in the top-right
        // corner.
        let label_size = theme::card::HINT_SIZE * scale;
        let glyph_scale = shapes.text_scale(frame.camera.zoom);
        for (hz, text) in [(100., "100"), (1_000., "1k"), (10_000., "10k")] {
            if hz < lo_hz || hz > hi_hz {
                continue;
            }
            paint_anchored_text(
                text,
                (label_size, glyph_scale),
                theme::fg::SECONDARY,
                (
                    plot.x_of_log(hz, lo_hz, hi_hz),
                    f32::from(plate.origin.y + plate.size.height) - label_size - 4. * scale,
                ),
                false,
                Paint {
                    shapes: &mut *shapes,
                    window: &mut *window,
                },
                cx,
            );
        }
        paint_anchored_text(
            detail,
            (label_size, glyph_scale),
            theme::fg::SECONDARY,
            (
                f32::from(plate.origin.x + plate.size.width) - 4. * scale,
                f32::from(plate.origin.y) + 3. * scale,
            ),
            true,
            Paint {
                shapes: &mut *shapes,
                window: &mut *window,
            },
            cx,
        );
    });
}
