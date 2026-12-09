use gpui_kit::{Axis, Bounds, Pixels, Window, fill, point, px, size};

use crate::ui::pages::graph::graph_canvas::{CanvasFrame, FaderAxis, NodeLayout};
use crate::ui::theme;

use super::super::NodeMeterReading;
use super::shared::rounded;

/// The two clip lamps share a contiguous outline at the loud end of the dial.
/// Hit testing uses this rect so clicking a lamp never moves the fader.
pub(in crate::ui) fn fader_clip_bounds(
    dial: Bounds<Pixels>,
    axis: FaderAxis,
    scale: f32,
) -> Bounds<Pixels> {
    let gap = px(3. * scale);
    let thickness = px(4. * scale);
    let width = px(theme::card::FADER_TRACK_H * scale);
    match axis.orientation() {
        Axis::Horizontal => Bounds::new(
            point(dial.right() + gap, dial.center().y - width / 2.),
            size(thickness, width),
        ),
        Axis::Vertical => Bounds::new(
            point(dial.center().x - width / 2., dial.top() - gap - thickness),
            size(width, thickness),
        ),
    }
}

pub(super) fn paint_fader_clips(
    dial: Bounds<Pixels>,
    axis: FaderAxis,
    scale: f32,
    clips: [bool; 2],
    window: &mut Window,
) {
    let bounds = fader_clip_bounds(dial, axis, scale);
    for (channel, clipped) in clips.into_iter().enumerate() {
        let channel = channel as f32;
        let lamp = match axis.orientation() {
            Axis::Horizontal => {
                let height = bounds.size.height / 2.;
                Bounds::new(
                    bounds.origin + point(px(0.), height * channel),
                    size(bounds.size.width, height),
                )
            }
            Axis::Vertical => {
                let width = bounds.size.width / 2.;
                Bounds::new(
                    bounds.origin + point(width * channel, px(0.)),
                    size(width, bounds.size.height),
                )
            }
        };
        window.paint_quad(fill(
            lamp,
            if clipped { theme::DANGER } else { theme::GRIP },
        ));
    }
}

pub(in crate::ui) fn paint_meter_bars(
    frame: &CanvasFrame,
    layout: &NodeLayout,
    reading: Option<&NodeMeterReading>,
    window: &mut Window,
) {
    let scale = layout.scale;
    for channel in 0..theme::card::METER_CHANNELS {
        let track = frame.window_rect(Bounds {
            origin: layout.meter.origin
                + point(channel as f32 * theme::card::METER_STRIDE * scale, 0.),
            size: size(theme::card::METER_W * scale, layout.meter.size.height),
        });
        rounded(track, theme::WINDOW_BG, scale, window);
        if let Some(level) = reading.and_then(|reading| reading.levels.as_ref()?.get(channel)) {
            crate::ui::widgets::meters::paint_meter_fill(track, *level, theme::WINDOW_BG, window);
        }
        let lamp = frame.window_rect(Bounds {
            origin: layout.meter.origin
                + point(
                    channel as f32 * theme::card::METER_STRIDE * scale,
                    -theme::card::METER_LAMP_REACH * scale,
                ),
            size: size(theme::card::METER_W * scale, 3. * scale),
        });
        let clipped = reading.is_some_and(|reading| reading.clips[channel]);
        rounded(
            lamp,
            if clipped { theme::DANGER } else { theme::GRIP },
            scale,
            window,
        );
    }
    if let Some(bounds) = layout.reduction
        && let Some(db) = reading
            .and_then(|reading| reading.reduction_db)
            .filter(|db| *db > 0.)
    {
        let height = bounds.size.height * (db / theme::card::REDUCTION_RANGE_DB).clamp(0., 1.);
        rounded(
            frame.window_rect(Bounds {
                size: size(bounds.size.width, height),
                ..bounds
            }),
            theme::WARNING,
            scale / 2.,
            window,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::point;

    #[test]
    fn clip_hit_region_is_disjoint_from_fader_travel_in_both_orientations() {
        for scale in [0.5, 1., 2.] {
            let horizontal_dial = Bounds::new(point(px(10.), px(20.)), size(px(200.), px(24.)));
            let horizontal = FaderAxis::new(
                f32::from(horizontal_dial.left()),
                f32::from(horizontal_dial.size.width),
                scale,
            );
            let clip = fader_clip_bounds(horizontal_dial, horizontal, scale);
            assert_eq!(clip.left(), horizontal_dial.right() + px(3. * scale));
            assert!(clip.origin.x > px(horizontal.center(1.)));
            assert_eq!(clip.size.width, px(4. * scale));

            let vertical_dial = Bounds::new(point(px(20.), px(10.)), size(px(24.), px(200.)));
            let vertical = FaderAxis::vertical(
                f32::from(vertical_dial.top()),
                f32::from(vertical_dial.size.height),
                scale,
            );
            let clip = fader_clip_bounds(vertical_dial, vertical, scale);
            assert_eq!(clip.bottom(), vertical_dial.top() - px(3. * scale));
            assert!(clip.bottom() < px(vertical.center(1.)));
            assert_eq!(clip.size.height, px(4. * scale));
        }
    }
}
