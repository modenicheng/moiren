use gpui_kit::{Bounds, Window, point, size};

use crate::ui::pages::graph::graph_canvas::{CanvasFrame, NodeLayout};
use crate::ui::theme;

use super::super::NodeMeterReading;
use super::shared::rounded;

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
                    -5. * scale,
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
    if let Some(bounds) = layout.reduction {
        rounded(frame.window_rect(bounds), theme::WINDOW_BG, scale, window);
        let reduction = reading.and_then(|reading| reading.reduction_db);
        let marker = Bounds {
            origin: bounds.origin - point(0., 5. * scale),
            size: size(bounds.size.width, 3. * scale),
        };
        rounded(
            frame.window_rect(marker),
            if reduction.is_some() {
                theme::WARNING
            } else {
                theme::GRIP
            },
            scale,
            window,
        );
        if let Some(db) = reduction.filter(|db| *db > 0.) {
            let height = bounds.size.height * (db / theme::card::REDUCTION_RANGE_DB).clamp(0., 1.);
            rounded(
                frame.window_rect(Bounds {
                    size: size(bounds.size.width, height),
                    ..bounds
                }),
                theme::WARNING,
                scale,
                window,
            );
        }
    }
}
