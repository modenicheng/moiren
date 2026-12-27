use gpui_kit::{Axis, Bounds, Pixels, Window, fill, point, px, size};

use crate::ui::pages::graph::geometry::{card_clip, card_tracks, fader_clip_bounds};
use crate::ui::pages::graph::graph_canvas::{CanvasFrame, FaderAxis, NodeLayout};
use crate::ui::theme;

use super::super::NodeMeterReading;
use super::shared::rounded;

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
            if clipped {
                theme::meter::CLIP
            } else {
                theme::meter::CLIP_IDLE
            },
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
    let levels = reading
        .and_then(|reading| reading.levels.as_ref())
        .map(|levels| levels.as_slice());
    let clips = reading.map_or([false; 2], |reading| reading.clips);
    paint_card_tracks(
        frame.window_rect(layout.meter),
        levels,
        theme::card::METER_CHANNELS,
        &clips,
        scale,
        window,
    );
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
            theme::meter::REDUCTION,
            scale / 2.,
            window,
        );
    }
}

pub(super) fn paint_card_tracks(
    bounds: Bounds<Pixels>,
    levels: Option<&[crate::ui::monitoring::DisplayLevel]>,
    channels: usize,
    clips: &[bool; 2],
    scale: f32,
    window: &mut Window,
) {
    for (channel, track) in card_tracks(bounds, channels, scale).enumerate() {
        rounded(track, theme::surface::CANVAS, scale, window);
        if let Some(level) = levels.and_then(|levels| levels.get(channel)) {
            crate::ui::widgets::meters::paint_meter_fill(
                track,
                *level,
                theme::surface::CANVAS,
                window,
            );
        }
        rounded(
            card_clip(track, scale),
            if clips[channel] {
                theme::meter::CLIP
            } else {
                theme::meter::CLIP_IDLE
            },
            scale,
            window,
        );
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::pages::graph::geometry::fader_clip_bounds;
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
            assert_eq!(clip.left(), horizontal_dial.right());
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
