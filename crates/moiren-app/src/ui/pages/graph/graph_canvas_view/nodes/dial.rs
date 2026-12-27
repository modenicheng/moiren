use gpui_kit::{
    App, Axis, BorderStyle, Bounds, FontWeight, PaintQuad, Pixels, Window, point, px, size,
};

use crate::ui::monitoring::DisplayLevel;

use crate::ui::pages::graph::graph_canvas::{CanvasFrame, CardKnob, FaderAxis, KnobLayout};
use crate::ui::theme;

use super::meters::paint_fader_clips;
use super::shared::{Label, Paint, paint_label, rounded};
use crate::ui::pages::graph::geometry::fader_clip_bounds;

const TRACK_END_OVERHANG: f32 = 2.;

pub(super) fn fader_track_start(axis: FaderAxis, scale: f32) -> f32 {
    axis.center(0.).min(axis.center(1.)) - TRACK_END_OVERHANG * scale
}

/// One shared fader/meter paint request. Missing position leaves
/// the cap absent; missing levels stay unknown and missing clips omit lamps.
pub(in crate::ui) struct FaderMeterReading<'a> {
    pub position: Option<f32>,
    pub unity: Option<f32>,
    pub levels: Option<&'a [DisplayLevel]>,
    pub clips: Option<[bool; 2]>,
}

pub(in crate::ui) fn paint_fader_meter_track(
    dial: Bounds<Pixels>,
    axis: FaderAxis,
    scale: f32,
    reading: FaderMeterReading<'_>,
    window: &mut Window,
) {
    use theme::card::{FADER_CAP_H, FADER_CAP_RADIUS, FADER_CAP_W, FADER_TRACK_H};

    let start = px(fader_track_start(axis, scale));
    let length = px((axis.center(1.) - axis.center(0.)).abs() + 2. * TRACK_END_OVERHANG * scale);
    let track_thickness = px(FADER_TRACK_H * scale);
    let track = match axis.orientation() {
        Axis::Horizontal => Bounds::new(
            point(start, dial.center().y - track_thickness / 2.),
            size(length, track_thickness),
        ),
        Axis::Vertical => Bounds::new(
            point(dial.center().x - track_thickness / 2., start),
            size(track_thickness, length),
        ),
    };
    let housing = if reading.clips.is_some() && axis.orientation() == Axis::Horizontal {
        track.union(&fader_clip_bounds(dial, axis, scale))
    } else {
        track
    };
    window.paint_quad(PaintQuad {
        bounds: housing,
        corner_radii: (3. * scale).into(),
        background: theme::surface::CANVAS.into(),
        border_widths: scale.into(),
        border_color: theme::border::DEFAULT,
        border_style: BorderStyle::default(),
    });

    if let Some(levels) = reading.levels {
        let lane_thickness = px(3. * scale);
        let lane_gap = px(scale);
        let lane_extent = match axis.orientation() {
            Axis::Horizontal => track.size.height,
            Axis::Vertical => track.size.width,
        };
        let lanes = levels.len().min(2);
        let lane_start = (lane_extent
            - (lane_thickness * lanes as f32 + lane_gap * lanes.saturating_sub(1) as f32))
            .max(px(0.))
            / 2.;
        for (channel, level) in levels.iter().take(lanes).enumerate() {
            let offset = lane_start + channel as f32 * (lane_thickness + lane_gap);
            let lane = match axis.orientation() {
                Axis::Horizontal => Bounds::new(
                    point(track.left(), track.top() + offset),
                    size(
                        (track.size.width - px(2. * scale)).max(px(0.)),
                        lane_thickness.min(track.size.height),
                    ),
                ),
                Axis::Vertical => Bounds::new(
                    point(track.left() + offset, track.top()),
                    size(
                        lane_thickness.min(track.size.width),
                        (track.size.height - px(2. * scale)).max(px(0.)),
                    ),
                ),
            };
            match axis.orientation() {
                Axis::Horizontal => crate::ui::widgets::meters::paint_meter_fill_horizontal(
                    lane,
                    *level,
                    theme::surface::CANVAS,
                    window,
                ),
                Axis::Vertical => crate::ui::widgets::meters::paint_meter_fill(
                    lane,
                    *level,
                    theme::surface::CANVAS,
                    window,
                ),
            }
        }
    } else if let (Some(unity), Some(position)) = (reading.unity, reading.position)
        && let (Some(unity), Some(position)) =
            (axis_position(axis, unity), axis_position(axis, position))
        && (unity - position).abs() > px(scale)
    {
        let fill = match axis.orientation() {
            Axis::Horizontal => Bounds::new(
                point(unity.min(position), dial.center().y - px(1.5 * scale)),
                size((unity - position).abs(), px(3. * scale)),
            ),
            Axis::Vertical => Bounds::new(
                point(dial.center().x - px(1.5 * scale), unity.min(position)),
                size(px(3. * scale), (unity - position).abs()),
            ),
        };
        rounded(fill, theme::surface::TRACK, scale, window);
    }

    if let Some(unity) = reading.unity.and_then(|unity| axis_position(axis, unity)) {
        let markers = match axis.orientation() {
            Axis::Horizontal => [
                Bounds::new(
                    point(unity - px(scale / 2.), track.top() - px(4. * scale)),
                    size(px(scale), px(3. * scale)),
                ),
                Bounds::new(
                    point(unity - px(scale / 2.), track.bottom() + px(scale)),
                    size(px(scale), px(3. * scale)),
                ),
            ],
            Axis::Vertical => [
                Bounds::new(
                    point(track.left() - px(4. * scale), unity - px(scale / 2.)),
                    size(px(3. * scale), px(scale)),
                ),
                Bounds::new(
                    point(track.right() + px(scale), unity - px(scale / 2.)),
                    size(px(3. * scale), px(scale)),
                ),
            ],
        };
        for marker in markers {
            rounded(marker, theme::fg::MUTED, scale / 2., window);
        }
    }

    if let Some(position) = reading
        .position
        .and_then(|position| axis_position(axis, position))
    {
        let cap = match axis.orientation() {
            Axis::Horizontal => Bounds::new(
                point(
                    position - px(FADER_CAP_W * scale / 2.),
                    dial.center().y - px(FADER_CAP_H * scale / 2.),
                ),
                size(px(FADER_CAP_W * scale), px(FADER_CAP_H * scale)),
            ),
            Axis::Vertical => Bounds::new(
                point(
                    dial.center().x - px(FADER_CAP_H * scale / 2.),
                    position - px(FADER_CAP_W * scale / 2.),
                ),
                size(px(FADER_CAP_H * scale), px(FADER_CAP_W * scale)),
            ),
        };
        rounded(cap, theme::fg::PRIMARY, FADER_CAP_RADIUS * scale, window);
        let index_w = px(scale.max(0.7));
        let index = match axis.orientation() {
            Axis::Horizontal => Bounds::new(
                point(position - index_w / 2., dial.center().y - px(3. * scale)),
                size(index_w, px(6. * scale)),
            ),
            Axis::Vertical => Bounds::new(
                point(dial.center().x - px(3. * scale), position - index_w / 2.),
                size(px(6. * scale), index_w),
            ),
        };
        rounded(index, theme::border::GRIP, f32::from(index_w / 2.), window);
    }

    if let Some(clips) = reading.clips {
        paint_fader_clips(dial, axis, scale, clips, window);
    }
}

fn axis_position(axis: FaderAxis, fraction: f32) -> Option<Pixels> {
    fraction
        .is_finite()
        .then(|| px(axis.center(fraction.clamp(0., 1.))))
}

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
            color: theme::fg::MUTED,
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
            color: theme::fg::PRIMARY,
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
    let axis = FaderAxis::new(f32::from(dial.left()), f32::from(dial.size.width), scale);
    paint_fader_meter_track(
        dial,
        axis,
        scale,
        FaderMeterReading {
            position: Some(knob.position),
            unity: Some(knob.origin),
            levels: levels.map(|levels| levels.as_slice()),
            clips: None,
        },
        window,
    );
}
