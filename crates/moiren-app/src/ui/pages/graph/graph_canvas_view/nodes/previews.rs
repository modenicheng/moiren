use gpui_kit::{App, Bounds, FontWeight, Hsla, TextAlign, point, px, size};

use crate::ui::pages::graph::graph_canvas::{CanvasFrame, TextLayout, matrix_cell};
use crate::ui::theme;
use rust_i18n::t;

use super::shared::{Label, Paint, ShapeStyle, paint_label, rounded};

/// The channel-mapper preview: one intensity cell per weight, tint-filled
/// over a dark grid so identity reads as a diagonal.
pub(super) fn paint_matrix_preview(
    frame: &CanvasFrame,
    bounds: Bounds<f32>,
    matrix: &[Vec<f64>],
    tint: Hsla,
    scale: f32,
    paint: Paint<'_>,
    cx: &mut App,
) {
    let Paint { shapes, window } = paint;
    let cap = theme::card::MATRIX_LIMIT;
    let rows = matrix.len();
    let columns = matrix.first().map_or(0, Vec::len);
    let mut label = |text: &str, x, y, width, size| {
        paint_label(
            frame,
            &TextLayout::new(x, y, width, size),
            Label {
                text,
                family: theme::FONT_UI,
                color: theme::TEXT_MUTED,
                right_aligned: false,
                weight: FontWeight::NORMAL,
            },
            Paint { shapes, window },
            cx,
        );
    };
    label(
        &t!(
            "%{outputs} outputs x %{inputs} inputs",
            outputs = rows,
            inputs = columns
        ),
        bounds.origin.x,
        bounds.origin.y - 2. * scale,
        bounds.size.width,
        10. * scale,
    );
    for input in 0..columns.min(cap) {
        let cell = matrix_cell(bounds, scale, 0, input);
        label(
            &(input + 1).to_string(),
            cell.origin.x + 5. * scale,
            cell.origin.y - 12. * scale,
            cell.size.width - 5. * scale,
            9. * scale,
        );
    }
    for output in 0..rows.min(cap) {
        let cell = matrix_cell(bounds, scale, output, 0);
        label(
            &t!("Out %{index}", index = output + 1),
            bounds.origin.x,
            cell.origin.y + 3. * scale,
            theme::card::MATRIX_LABEL_W * scale,
            10. * scale,
        );
    }
    for (output, weights) in matrix.iter().enumerate().take(cap) {
        for (input, &weight) in weights.iter().enumerate().take(cap) {
            let cell = matrix_cell(bounds, scale, output, input);
            let cell_bounds = frame.window_rect(cell);
            rounded(cell_bounds, theme::WINDOW_BG, 2. * scale, window);
            if weight != 0. {
                let color = if weight < 0. { theme::WARNING } else { tint };
                rounded(
                    cell_bounds,
                    color.opacity(0.25 + (weight.abs().min(1.) as f32) * 0.6),
                    2. * scale,
                    window,
                );
            }
        }
    }
}

/// The rack chain: one glyph per stage in signal order, with a count when
/// the chain outgrows the body.
pub(super) fn paint_rack_chain(
    frame: &CanvasFrame,
    bounds: Bounds<f32>,
    stages: &[&'static str],
    tint: Hsla,
    scale: f32,
    paint: Paint<'_>,
    cx: &mut App,
) {
    let Paint { shapes, window } = paint;
    let grid = frame.window_rect(bounds);
    let icon = 14. * scale;
    let stride = 20. * scale;
    let top = grid.origin.y + px((f32::from(grid.size.height) - icon) / 2.);
    let shown = stages.len().min(12);
    for (index, stage) in stages.iter().take(shown).enumerate() {
        let _ = window.paint_svg(
            Bounds {
                origin: point(grid.origin.x + px(index as f32 * stride), top),
                size: size(px(icon), px(icon)),
            },
            format!("icons/{stage}.svg").into(),
            None,
            gpui_kit::TransformationMatrix::unit(),
            tint,
            cx,
        );
    }
    if stages.len() > shown {
        let label = format!("+{}", stages.len() - shown);
        let line = shapes.fitted(
            window,
            &label,
            ShapeStyle::new(
                theme::TEXT_XS * scale,
                theme::FONT_MONO,
                FontWeight::NORMAL,
                theme::TEXT_FAINT,
            ),
            40. * scale,
        );
        let _ = line.paint(
            point(grid.origin.x + px(shown as f32 * stride), top),
            px(theme::TEXT_XS * scale + 2.),
            TextAlign::Left,
            None,
            window,
            cx,
        );
    }
}
