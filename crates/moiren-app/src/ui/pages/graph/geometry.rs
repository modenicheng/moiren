//! Shared hit geometry for the graph canvas, application rows and meter lamps.

use gpui_kit::{Axis, Bounds, Pixels, Point, point, px, size};

use super::graph_canvas::{ApplicationRowLayout, CanvasFrame, FaderAxis};
use crate::ui::theme;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowControl {
    Handle,
    /// The application icon: a press toggles the row's Windows session mute.
    Icon,
    Gain,
    Clip,
    Label,
}

pub(in crate::ui::pages::graph) fn row_axis(
    frame: &CanvasFrame,
    layout: ApplicationRowLayout,
    scale: f32,
) -> FaderAxis {
    let dial = frame.window_rect(layout.fader);
    FaderAxis::new(f32::from(dial.left()), f32::from(dial.size.width), scale)
}

/// The icon's press target: the icon column for the row's full height.
/// A taller column than the glyph keeps the toggle easy to hit without
/// taking width from the row's text.
fn icon_hit(layout: ApplicationRowLayout) -> Bounds<f32> {
    Bounds::new(
        point(layout.icon.origin.x, layout.bounds.origin.y),
        size(layout.icon.size.width, layout.bounds.size.height),
    )
}

pub(super) fn hit_row(
    frame: &CanvasFrame,
    layout: ApplicationRowLayout,
    scale: f32,
    local: Point<f32>,
) -> RowControl {
    if layout.handle.contains(&local) {
        RowControl::Handle
    } else if icon_hit(layout).contains(&local) {
        RowControl::Icon
    } else if layout.fader.contains(&local) {
        RowControl::Gain
    } else if fader_clip_bounds(
        frame.window_rect(layout.fader),
        row_axis(frame, layout, scale),
        scale,
    )
    .contains(&(frame.bounds.origin + point(px(local.x), px(local.y))))
    {
        RowControl::Clip
    } else {
        RowControl::Label
    }
}

/// The two clip lamps share a contiguous outline at the loud end of the dial.
/// Hit testing uses this rect so clicking a lamp never moves the fader.
pub(in crate::ui) fn fader_clip_bounds(
    dial: Bounds<Pixels>,
    axis: FaderAxis,
    scale: f32,
) -> Bounds<Pixels> {
    let gap = px(3. * scale);
    let thickness = px(theme::card::APPLICATION_CLIP_W * scale);
    let width = px(theme::card::FADER_TRACK_H * scale);
    match axis.orientation() {
        Axis::Horizontal => Bounds::new(
            point(dial.right(), dial.center().y - width / 2.),
            size(thickness, width),
        ),
        Axis::Vertical => Bounds::new(
            point(dial.center().x - width / 2., dial.top() - gap - thickness),
            size(width, thickness),
        ),
    }
}

pub(super) fn card_tracks(
    bounds: Bounds<Pixels>,
    channels: usize,
    scale: f32,
) -> impl Iterator<Item = Bounds<Pixels>> {
    let lanes = channels.min(theme::card::METER_CHANNELS);
    let width = px(theme::card::METER_W * scale);
    let stride = px(theme::card::METER_STRIDE * scale);
    let span = width + stride * lanes.saturating_sub(1) as f32;
    let left = bounds.center().x - span / 2.;
    (0..lanes).map(move |channel| {
        Bounds::new(
            point(left + stride * channel as f32, bounds.top()),
            size(width, bounds.size.height),
        )
    })
}

pub(super) fn card_clip(track: Bounds<Pixels>, scale: f32) -> Bounds<Pixels> {
    Bounds::new(
        point(
            track.left(),
            track.top() - px(theme::card::METER_LAMP_REACH * scale),
        ),
        size(track.size.width, px(3. * scale)),
    )
}

pub(in crate::ui) fn card_clip_hit(
    bounds: Bounds<Pixels>,
    channels: usize,
    scale: f32,
    point: Point<Pixels>,
) -> bool {
    card_tracks(bounds, channels, scale).any(|track| card_clip(track, scale).contains(&point))
}
