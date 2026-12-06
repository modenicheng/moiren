use gpui_kit::{
    App, BorderStyle, Bounds, FontWeight, PaintQuad, TransformationMatrix, point, size,
};
use rust_i18n::t;

use crate::ui::pages::graph::graph_canvas::{BindingChip, CanvasFrame, ChipLayout, TextLayout};
use crate::ui::theme;

use super::shared::{Label, Paint, paint_label};

/// A binding chip: what this source/sink card is wired to. Unbound chips
/// sit quieter — surface fill, faint text — so the missing binding reads
/// as a prompt rather than an error.
pub(super) fn paint_binding_chip(
    frame: &CanvasFrame,
    layout: &ChipLayout,
    chip: &BindingChip,
    tint: gpui_kit::Hsla,
    card: &crate::ui::pages::graph::graph_canvas::NodeLayout,
    paint: Paint<'_>,
    cx: &mut App,
) {
    let Paint { shapes, window } = paint;
    let scale = card.scale;
    let bounds = frame.window_rect(layout.bounds);
    window.paint_quad(PaintQuad {
        bounds,
        corner_radii: (theme::RADIUS_SM * scale).into(),
        background: if chip.unbound {
            theme::SURFACE_4.into()
        } else {
            theme::SURFACE.into()
        },
        border_widths: 0f32.into(),
        border_color: theme::controls::TRANSPARENT,
        border_style: BorderStyle::default(),
    });
    let _ = window.paint_svg(
        frame.window_rect(layout.icon),
        format!("icons/{}.svg", chip.icon).into(),
        None,
        TransformationMatrix::unit(),
        if chip.unbound {
            theme::TEXT_FAINT
        } else {
            tint
        },
        cx,
    );
    paint_label(
        frame,
        &layout.label,
        Label {
            text: &chip.label,
            family: theme::FONT_UI,
            color: if chip.unbound {
                theme::TEXT_FAINT
            } else {
                theme::TEXT
            },
            right_aligned: false,
            weight: gpui_kit::FontWeight::NORMAL,
        },
        Paint {
            shapes: &mut *shapes,
            window: &mut *window,
        },
        cx,
    );
    let _ = window.paint_svg(
        frame.window_rect(layout.chevron),
        if layout.opens_details {
            "icons/chevron-right.svg"
        } else {
            "icons/chevron-down.svg"
        }
        .into(),
        None,
        TransformationMatrix::unit(),
        theme::TEXT_FAINT,
        cx,
    );
    if let Some(button) = layout.app_volume {
        paint_app_volume(frame, button, scale, Paint { shapes, window }, cx);
    }
}

fn paint_app_volume(
    frame: &CanvasFrame,
    button: Bounds<f32>,
    scale: f32,
    paint: Paint<'_>,
    cx: &mut App,
) {
    let Paint { shapes, window } = paint;
    window.paint_quad(PaintQuad {
        bounds: frame.window_rect(button),
        corner_radii: (theme::RADIUS_SM * scale).into(),
        background: theme::SURFACE.into(),
        border_widths: 0f32.into(),
        border_color: theme::controls::TRANSPARENT,
        border_style: BorderStyle::default(),
    });
    let inset = theme::SPACE_1_5 * scale;
    let icon = theme::card::CHIP_ICON * scale;
    let _ = window.paint_svg(
        frame.window_rect(Bounds {
            origin: point(button.origin.x + inset, button.center().y - icon / 2.),
            size: size(icon, icon),
        }),
        "icons/adjustments.svg".into(),
        None,
        TransformationMatrix::unit(),
        theme::TEXT_MUTED,
        cx,
    );
    let label = TextLayout::new(
        button.origin.x + icon + 2. * inset,
        button.center().y - (theme::TEXT_CAPTION + 2.) * scale / 2.,
        button.size.width - icon - 3. * inset,
        theme::TEXT_CAPTION * scale,
    );
    paint_label(
        frame,
        &label,
        Label {
            text: &t!("App volume"),
            family: theme::FONT_UI,
            color: theme::TEXT,
            right_aligned: false,
            weight: FontWeight::NORMAL,
        },
        Paint { shapes, window },
        cx,
    );
}
