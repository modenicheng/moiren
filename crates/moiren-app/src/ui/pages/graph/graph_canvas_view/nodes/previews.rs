use gpui_kit::{App, Bounds, FontWeight, Hsla};

use crate::ui::pages::graph::graph_canvas::{CanvasFrame, TextLayout, matrix_cell};
use crate::ui::theme;
use moiren_i18n::t;

use super::shared::{Label, Paint, paint_label, rounded};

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
                color: theme::fg::SECONDARY,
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
            rounded(cell_bounds, theme::surface::CANVAS, 2. * scale, window);
            if weight != 0. {
                let color = if weight < 0. {
                    theme::status::WARNING
                } else {
                    tint
                };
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
