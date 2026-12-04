use gpui_kit::{App, Bounds, FontWeight, Pixels, Window, point, px, size};

use crate::ui::monitoring::DisplayLevel;

use crate::ui::pages::graph::graph_canvas::{CanvasFrame, CardKnob, KnobLayout};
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
    let inset = px(5. * scale);
    let left = dial.origin.x + inset;
    let span = dial.size.width - 2. * inset;
    let center_y = dial.origin.y + dial.size.height / 2.;
    let at = |part: f32| left + span * part;
    let unity = at(knob.origin);
    let position = at(knob.position);
    let track = Bounds {
        origin: point(left, center_y - px(4. * scale)),
        size: size(span, px(8. * scale)),
    };
    if let Some(levels) = levels {
        let lane_h = px(3.5 * scale);
        rounded(track, theme::WINDOW_BG, scale, window);
        for (channel, level) in levels.iter().enumerate() {
            crate::ui::widgets::meters::paint_meter_fill_horizontal(
                Bounds {
                    origin: track.origin + point(px(0.), px(channel as f32 * 4.5 * scale)),
                    size: size(span, lane_h),
                },
                *level,
                theme::WINDOW_BG,
                window,
            );
        }
    } else {
        rounded(track, theme::WINDOW_BG, scale, window);
        if (unity - position).abs() > px(scale) {
            rounded(
                Bounds {
                    origin: point(unity.min(position), center_y - px(2. * scale)),
                    size: size((unity - position).abs(), px(4. * scale)),
                },
                theme::TRACK_FILL,
                scale,
                window,
            );
        }
    }
    rounded(
        Bounds {
            origin: point(unity - px(scale / 2.), center_y - px(6. * scale)),
            size: size(px(scale), px(12. * scale)),
        },
        theme::TEXT_FAINT,
        scale,
        window,
    );
    rounded(
        Bounds {
            origin: point(position - px(4. * scale), center_y - px(8. * scale)),
            size: size(px(8. * scale), px(16. * scale)),
        },
        theme::card::THUMB,
        2. * scale,
        window,
    );
}
