use gpui_kit::{App, BorderStyle, Bounds, FontWeight, PaintQuad, Pixels, Window, point, px, size};

use crate::ui::monitoring::DisplayLevel;

use crate::ui::pages::graph::graph_canvas::{CanvasFrame, CardKnob, FaderAxis, KnobLayout};
use crate::ui::theme;

use super::shared::{Label, Paint, paint_label, rounded};

pub(super) fn paint_knob(
    frame: &CanvasFrame,
    layout: &KnobLayout,
    knob: &CardKnob,
    scale: f32,
    levels: Option<&[DisplayLevel; 2]>,
    paint: Paint<'_>,
    cx: &mut App,
) {
    let Paint { shapes, window } = paint;
    let dial = frame.window_rect(layout.dial);
    if knob.control.horizontal() {
        paint_fader_track(dial, knob, scale, levels, window);
    } else {
        crate::ui::widgets::rotary::paint_rotary(dial, knob.position, knob.origin, window);
    }
    paint_label(
        frame,
        &layout.label,
        Label {
            text: &knob.label,
            family: theme::FONT_UI,
            color: theme::TEXT_FAINT,
            right_aligned: false,
            weight: FontWeight::NORMAL,
        },
        Paint {
            shapes: &mut *shapes,
            window: &mut *window,
        },
        cx,
    );
    paint_label(
        frame,
        &layout.value,
        Label {
            text: &knob.value_text,
            family: theme::FONT_MONO,
            color: theme::TEXT,
            right_aligned: knob.control.horizontal(),
            weight: FontWeight::NORMAL,
        },
        Paint {
            shapes: &mut *shapes,
            window: &mut *window,
        },
        cx,
    );
}

pub(in crate::ui) fn paint_fader_track(
    dial: Bounds<Pixels>,
    knob: &CardKnob,
    scale: f32,
    levels: Option<&[DisplayLevel; 2]>,
    window: &mut Window,
) {
    use theme::card::{FADER_CAP_H, FADER_CAP_RADIUS, FADER_CAP_W, FADER_TRACK_H};

    let axis = FaderAxis::new(f32::from(dial.left()), f32::from(dial.size.width), scale);
    let left = px(axis.center(0.));
    let span = px(axis.center(1.)) - left;
    let center_y = dial.origin.y + dial.size.height / 2.;
    let unity = px(axis.center(knob.origin));
    let position = px(axis.center(knob.position));
    let track_h = px(FADER_TRACK_H * scale);
    let track = Bounds {
        origin: point(left - px(2. * scale), center_y - track_h / 2.),
        size: size(span + px(4. * scale), track_h),
    };
    window.paint_quad(PaintQuad {
        bounds: track,
        corner_radii: (3. * scale).into(),
        background: theme::WINDOW_BG.into(),
        border_widths: scale.into(),
        border_color: theme::BORDER,
        border_style: BorderStyle::default(),
    });
    if let Some(levels) = levels {
        let lane_h = px(3. * scale);
        for (channel, level) in levels.iter().enumerate() {
            crate::ui::widgets::meters::paint_meter_fill_horizontal(
                Bounds {
                    origin: point(left, track.top() + px((1.5 + channel as f32 * 4.) * scale)),
                    size: size(span - px(2.), lane_h),
                },
                *level,
                theme::WINDOW_BG,
                window,
            );
        }
    } else if (unity - position).abs() > px(scale) {
        rounded(
            Bounds {
                origin: point(unity.min(position), center_y - px(1.5 * scale)),
                size: size((unity - position).abs(), px(3. * scale)),
            },
            theme::TRACK_FILL,
            scale,
            window,
        );
    }
    // Mark unity outside the signal lanes so it cannot read as a peak.
    for top in [track.top() - px(4. * scale), track.bottom() + px(scale)] {
        rounded(
            Bounds::new(
                point(unity - px(scale / 2.), top),
                size(px(scale), px(3. * scale)),
            ),
            theme::TEXT_FAINT,
            scale / 2.,
            window,
        );
    }
    let cap = Bounds::new(
        point(
            position - px(FADER_CAP_W * scale / 2.),
            center_y - px(FADER_CAP_H * scale / 2.),
        ),
        size(px(FADER_CAP_W * scale), px(FADER_CAP_H * scale)),
    );
    rounded(cap, theme::TEXT, FADER_CAP_RADIUS * scale, window);
    let index_w = px(scale.max(0.7));
    rounded(
        Bounds {
            origin: point(position - index_w / 2., center_y - px(3. * scale)),
            size: size(index_w, px(6. * scale)),
        },
        theme::GRIP,
        f32::from(index_w / 2.),
        window,
    );
}
