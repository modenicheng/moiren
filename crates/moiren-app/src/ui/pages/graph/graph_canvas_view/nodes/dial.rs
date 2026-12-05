use gpui_kit::{App, BorderStyle, Bounds, FontWeight, PaintQuad, Pixels, Window, point, px, size};

use crate::ui::monitoring::DisplayLevel;

use crate::ui::pages::graph::graph_canvas::{CanvasFrame, CardKnob, FaderAxis, KnobLayout};
use crate::ui::theme;

use super::geometry::{arc_capsule_path, capsule_path};
use super::shared::{Label, Paint, paint_label, rounded};

/// One knob dial, parameterized by the sweep it turns through and where
/// its value arc anchors: a neutral pill-ended track over the whole sweep,
/// the value portion filled in `TRACK_FILL` from the control's origin to
/// its position (unipolar knobs fill from the floor, bipolar ones from
/// their neutral point, in whichever direction the value lies), and a
/// slim pill pointer at the value angle. Screen angles run from
/// `DIAL_SWEEP_START` with y pointing down, so the sweep starts bottom-
/// left, passes the top, and ends bottom-right.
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
        let center = (
            f32::from(dial.origin.x) + f32::from(dial.size.width) / 2.,
            f32::from(dial.origin.y) + f32::from(dial.size.height) / 2.,
        );
        let track = theme::card::DIAL_TRACK_W * scale;
        let radius = f32::from(dial.size.width) / 2. - track;
        let angle_at = |fraction: f32| {
            theme::card::DIAL_SWEEP_START + theme::card::DIAL_SWEEP_DEG * fraction.clamp(0., 1.)
        };
        if let Ok(path) = arc_capsule_path(center, radius, track / 2., angle_at(0.), angle_at(1.)) {
            window.paint_path(path, theme::WINDOW_BG);
        }
        let (from, to) = if knob.position >= knob.origin {
            (knob.origin, knob.position)
        } else {
            (knob.position, knob.origin)
        };
        if to - from > 0.002
            && let Ok(path) =
                arc_capsule_path(center, radius, track / 2., angle_at(from), angle_at(to))
        {
            window.paint_path(path, theme::TRACK_FILL);
        }
        // Pointer from the hub to the track's inner edge: two thirds of the
        // old 1.6× stroke, with pill ends.
        let angle = angle_at(knob.position).to_radians();
        let direction = (angle.cos(), angle.sin());
        let (inner, outer) = (radius * 0.35, radius - track);
        if let Ok(path) = capsule_path(
            (
                center.0 + direction.0 * inner,
                center.1 + direction.1 * inner,
            ),
            (
                center.0 + direction.0 * outer,
                center.1 + direction.1 * outer,
            ),
            track * 0.8 / 2.,
        ) {
            window.paint_path(path, theme::card::THUMB);
        }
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
    window.paint_quad(PaintQuad {
        bounds: cap,
        corner_radii: (FADER_CAP_RADIUS * scale).into(),
        background: theme::SURFACE.into(),
        border_widths: scale.max(0.6).into(),
        border_color: theme::TEXT_FAINT,
        border_style: BorderStyle::default(),
    });
    // A smaller face leaves a dark rim; the light index marks the exact value.
    let bevel = px(2. * scale);
    rounded(
        Bounds::new(
            cap.origin + point(bevel, bevel),
            cap.size - size(2. * bevel, 2. * bevel),
        ),
        theme::TRACK_FILL,
        scale,
        window,
    );
    let index_w = px((1.4 * scale).max(0.7));
    rounded(
        Bounds {
            origin: point(position - index_w / 2., center_y - px(5. * scale)),
            size: size(index_w, px(10. * scale)),
        },
        theme::TEXT,
        f32::from(index_w / 2.),
        window,
    );
}
