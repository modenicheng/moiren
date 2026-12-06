//! The dynamics family static transfer curve in the inspector.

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
                            paint_dynamics_plot(bounds, curve, 1.0, window);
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
