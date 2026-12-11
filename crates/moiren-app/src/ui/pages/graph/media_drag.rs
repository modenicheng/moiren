//! The media card's drag-sort overlay: the drop indicator line, the list
//! window's "drop container" outline and the ghost row of the dragged track,
//! plus the edge auto-scroll the frame pump applies while the dragged
//! pointer rests near the window's top or bottom edge. Everything here is
//! per-frame or pointer-driven — none of it may enter the cached canvas or
//! its key — and the cached layer keeps the dragged row's slot empty at its
//! original place, so the line on row `insert_at`'s upper edge is exactly
//! where the track lands on release. The ghost sits beside the list window,
//! never over it: the rows and the line stay visible for the whole drag.

use std::time::{Duration, Instant};

use super::*;
use crate::ui::pages::graph::graph_canvas::{CanvasFrame, CanvasNode, MediaLayout, carve};
use crate::ui::pages::graph::media_card;
// Imported by name: the `super::*` glob also carries gpui_kit's own
// `Style`, which would otherwise win the name for these constructors.
use crate::ui::pages::graph::media_live::{Style, fitted_line};

/// The auto-scroll's engage band inside the list window's edges, in
/// unscaled px: a pointer this close starts dragging the offset, faster
/// the closer it sits to the edge itself.
const EDGE_BAND: f32 = 12.;
/// The auto-scroll's top speed, in unscaled list px per second. The pump
/// runs once per display frame, so the step is the speed times the elapsed
/// time, never a fixed distance per frame: the list would scroll four times
/// faster on a 240 Hz display than on a 60 Hz one.
const EDGE_SPEED: f32 = 120.;
/// The longest stretch of time one pump may advance: after a stalled frame
/// the list resumes where it stopped instead of jumping.
const MAX_STEP_TIME: Duration = Duration::from_millis(50);
/// The drop indicator line's thickness, in window px (unscaled so the line
/// keeps a crisp edge at every zoom, like the cards' outlines).
const DROP_LINE_H: f32 = 2.;

/// Pure: the drop indicator line's y in unscaled list content coordinates
/// (`insert_at * MEDIA_ROW_H`, the boundary row's upper edge) and whether
/// to draw it at all — `None` exactly when the release would dispatch no
/// edit (`media_card::move_target`): the boundary is one of the dragged
/// row's own slot's two edges, its original position.
pub(in crate::ui::pages::graph) fn drop_line(insert_at: usize, from: usize) -> Option<f32> {
    media_card::move_target(insert_at, from)?;
    Some(insert_at as f32 * theme::card::MEDIA_ROW_H)
}

/// Pure: the auto-scroll speed for a pointer resting at
/// `pointer_y_in_list` (unscaled list-local px; negative above the window,
/// past `list_height` below it), in unscaled px per second. The ramp starts
/// `EDGE_BAND` px from an edge and reaches `EDGE_SPEED` at the edge itself;
/// the middle of the window holds still, and past either edge the list runs
/// at the full speed.
pub(in crate::ui::pages::graph) fn edge_scroll_speed(
    pointer_y_in_list: f32,
    list_height: f32,
) -> f32 {
    let ramp = |distance: f32| EDGE_SPEED * (1. - distance / EDGE_BAND).clamp(0., 1.);
    if pointer_y_in_list < 0. {
        return -EDGE_SPEED;
    }
    if pointer_y_in_list > list_height {
        return EDGE_SPEED;
    }
    if pointer_y_in_list <= list_height / 2. {
        -ramp(pointer_y_in_list)
    } else {
        ramp(list_height - pointer_y_in_list)
    }
}

/// Pure: one pump's scroll step for a speed and the time since the previous
/// pump, capped at `MAX_STEP_TIME`.
pub(in crate::ui::pages::graph) fn edge_scroll_step(speed: f32, elapsed: Duration) -> f32 {
    speed * elapsed.min(MAX_STEP_TIME).as_secs_f32()
}

/// Pure: the ghost chip's horizontal span in window px, or `None` when
/// neither side of the list window can take it and the caller has to cover
/// the list after all. Right of the list when the chip — `natural_width`,
/// title unfitted — fits between the list and the frame's right edge, left
/// of it otherwise; a side too narrow for the whole title still takes the
/// chip with the title fitted to the room, the wider side first, and never
/// narrower than `min_width` (the chip without a title). Each room is clear
/// of `gap` to the list and `inset` to the frame's edge.
pub(in crate::ui::pages::graph) fn ghost_span(
    list: Bounds<Pixels>,
    frame: Bounds<Pixels>,
    natural_width: f32,
    min_width: f32,
    gap: f32,
    inset: f32,
) -> Option<(f32, f32)> {
    let (list_left, list_right) = (f32::from(list.left()), f32::from(list.right()));
    let room_right = f32::from(frame.right()) - inset - (list_right + gap);
    let room_left = (list_left - gap) - (f32::from(frame.left()) + inset);
    if natural_width <= room_right {
        return Some((list_right + gap, natural_width));
    }
    if natural_width <= room_left {
        return Some((list_left - gap - natural_width, natural_width));
    }
    // Neither side takes the whole title: the wider one takes the chip at
    // the full width of its room, and the caller fits the title into it.
    let (left, room) = if room_right >= room_left {
        (list_right + gap, room_right)
    } else {
        (list_left - gap - room_left, room_left)
    };
    (room >= min_width).then_some((left, room))
}

/// Edge auto-scroll while a track drag rests near the list window's top or
/// bottom edge. Runs before each hot-layer frame; the scroll write notifies
/// here (a pump-stage notify is the one that lands), so the caller may
/// ignore the returned flag.
pub(in crate::ui::pages::graph) fn pump(
    shell: &mut StudioShell,
    cx: &mut Context<StudioShell>,
) -> bool {
    let Some(gesture) = shell.graph_gestures.media else {
        return false;
    };
    if !gesture.moved {
        return false;
    }
    // Copy the speed and the clamped range out of the published frame: the
    // scroll store below is written through the shell and this read must
    // not span it.
    let scroll = shell.graph_view.canvas_frame.read().and_then(|frame| {
        let (card, layout) = frame
            .world
            .nodes
            .iter()
            .zip(&frame.nodes)
            .find(|(card, _)| card.node_id == Some(gesture.node))?;
        let media = layout.media.as_ref()?;
        let local =
            frame.local_position((f32::from(gesture.pointer.x), f32::from(gesture.pointer.y)));
        let y = (local.1 - media.list.origin.y) / media.scale;
        let speed = edge_scroll_speed(y, theme::card::MEDIA_ROWS as f32 * theme::card::MEDIA_ROW_H);
        if speed == 0. {
            return None;
        }
        let limit = media.scroll_limit(card.media.as_ref().map_or(0, |media| media.tracks.len()));
        Some((speed, limit))
    });
    let now = Instant::now();
    let Some((speed, limit)) = scroll else {
        // Off both bands nothing moves; re-entering one starts a fresh clock.
        if let Some(gesture) = shell.graph_gestures.media.as_mut() {
            gesture.tick = None;
        }
        return false;
    };
    let Some(gesture) = shell.graph_gestures.media.as_mut() else {
        return false;
    };
    let (node, pointer) = (gesture.node, gesture.pointer);
    // The first pump in a band only starts the clock: no time has elapsed
    // to scale yet.
    let Some(since) = gesture.tick.replace(now) else {
        return false;
    };
    let step = edge_scroll_step(speed, now.saturating_duration_since(since));
    let previous = shell.graph_view.media_scroll.get(node).min(limit);
    let next = (previous + step).clamp(0., limit);
    if next == previous {
        return false;
    }
    shell.graph_view.media_scroll.set(node, next);
    // The rows moved under a stationary pointer: the drop line follows the
    // content, not the pointer, so re-resolve the boundary — the same call
    // the pointer-move path makes.
    media_card::update_insert_at(shell, pointer);
    cx.notify();
    true
}

/// The drag-sort visuals: the list window's tinted outline, the drop
/// indicator line and the ghost row of the dragged track. Nothing paints
/// before the drag threshold is crossed — the cached layer still shows
/// every row, including the dragged one, at that point.
pub(in crate::ui::pages::graph) fn paint(
    frame: &CanvasFrame,
    shell: &StudioShell,
    window: &mut Window,
    cx: &mut Context<StudioShell>,
) {
    let Some(gesture) = shell.graph_gestures.media else {
        return;
    };
    if !gesture.moved {
        return;
    }
    let Some(index) = frame
        .world
        .nodes
        .iter()
        .position(|node| node.node_id == Some(gesture.node))
    else {
        return;
    };
    let node = &frame.world.nodes[index];
    let layout = &frame.nodes[index];
    let Some(media_layout) = layout.media.as_ref() else {
        return;
    };
    if !layout.card.intersects(&frame.viewport()) {
        return;
    }
    // Same rule as the readouts: a later card overlapping the list window
    // would be cut into by this overlay's paint, so the window keeps its
    // cached pixels until the next rebuild.
    let covered = frame.world.nodes[index + 1..]
        .iter()
        .zip(&frame.nodes[index + 1..])
        .any(|(_, later)| later.card.intersects(&media_layout.list));
    if covered {
        return;
    }
    let tint = node.tint();
    let scroll = frame.media_scroll(gesture.node);
    // The HUD overlays live in the cached panel beneath this layer: carve
    // their rects out of every piece so the indicators never paint over
    // them (the same masks the readouts paint through).
    let overlays = shell.graph_view.overlays.rects();
    let pieces = carve(frame.window_rect(layout.card), &overlays);
    window.with_content_mask(
        Some(ContentMask {
            bounds: frame.bounds,
        }),
        |window| {
            for piece in pieces {
                window.with_content_mask(Some(ContentMask { bounds: piece }), |window| {
                    paint_list_outline(frame, media_layout, tint, window);
                    if let Some(y) = drop_line(gesture.insert_at, gesture.from) {
                        paint_drop_line(frame, media_layout, scroll, y, tint, window);
                    }
                });
            }
            // The ghost sits beside the list window and follows the pointer
            // vertically, which may rest off the card, so it paints against
            // the whole canvas, carved around the HUD.
            paint_ghost_row(frame, node, media_layout, &gesture, &overlays, window, cx);
        },
    );
}

/// The list window's 1px tinted outline: the drag's "this is the drop
/// container" marker.
fn paint_list_outline(
    frame: &CanvasFrame,
    media_layout: &MediaLayout,
    tint: Hsla,
    window: &mut Window,
) {
    window.paint_quad(PaintQuad {
        bounds: frame.window_rect(media_layout.list),
        corner_radii: (theme::RADIUS_SM * media_layout.scale).into(),
        background: theme::controls::TRANSPARENT.into(),
        border_widths: theme::HAIRLINE_W.into(),
        border_color: tint,
        border_style: BorderStyle::default(),
    });
}

/// The 2px full-width indicator line on the boundary row's upper edge. `y`
/// arrives in unscaled list content coordinates; a boundary scrolled out of
/// the window clamps against the window's edge — the auto-scroll brings it
/// back — and the line hugs the inside of the window there.
fn paint_drop_line(
    frame: &CanvasFrame,
    media_layout: &MediaLayout,
    scroll: f32,
    y: f32,
    tint: Hsla,
    window: &mut Window,
) {
    let list = media_layout.list;
    let scale = media_layout.scale;
    let y = list.origin.y + (y - scroll) * scale;
    let top = (y - DROP_LINE_H / 2.).max(list.origin.y);
    let height = (list.bottom() - top).clamp(0., DROP_LINE_H);
    window.paint_quad(PaintQuad {
        bounds: frame.window_rect(Bounds::new(
            point(list.origin.x, top),
            size(list.size.width, height),
        )),
        corner_radii: (DROP_LINE_H / 2.).into(),
        background: tint.into(),
        border_widths: 0f32.into(),
        border_color: theme::controls::TRANSPARENT,
        border_style: BorderStyle::default(),
    });
}

/// The ghost of the dragged row: a small rounded chip with the track's
/// title and duration in the fonts the cached rows wear. It sits beside the
/// list window — right of it when the chip fits before the frame's edge,
/// left otherwise, a long title giving way to the room rather than pushing
/// the chip over the rows, see [`ghost_span`] — and centers on the pointer
/// vertically. Only a frame too narrow for the chip on both sides puts it
/// back over the list, with the chip, not the pointer, kept between the
/// window's edges. As a whole it is clamped inside the canvas frame, with
/// the HUD rects carved out.
fn paint_ghost_row(
    frame: &CanvasFrame,
    node: &CanvasNode,
    media_layout: &MediaLayout,
    gesture: &media_card::Gesture,
    overlays: &[Bounds<Pixels>],
    window: &mut Window,
    cx: &mut App,
) {
    let tint = node.tint();
    let Some(media) = node.media.as_ref() else {
        return;
    };
    let Some(track) = media.tracks.get(gesture.from) else {
        return;
    };
    let scale = media_layout.scale;
    let pad = theme::SPACE_2 * scale;
    let gap = theme::SPACE_2 * scale;
    let height = px(theme::card::MEDIA_ROW_H * scale);
    // The dragged row owns the fonts: the ghost borrows the row's title and
    // duration styles so it reads as the row itself. Scroll only moves rows
    // vertically, so its value is irrelevant here.
    let row = media_layout.row(media.tracks.len(), gesture.from, 0.);
    let font = row.title.font_size;
    let duration = fitted_line(
        window,
        &track.duration,
        Style {
            size: row.duration.font_size,
            family: theme::FONT_MONO,
            weight: FontWeight::NORMAL,
            color: theme::TEXT_MUTED,
        },
        (media_layout.list.size.width - 2. * pad).max(0.),
    );
    let title_style = Style {
        size: font,
        family: theme::FONT_UI,
        weight: FontWeight::NORMAL,
        color: theme::TEXT,
    };
    // Fitted the way the row itself shows it: to the list window's width.
    let natural = fitted_line(
        window,
        &track.title,
        title_style,
        (media_layout.list.size.width - 2. * pad - gap - f32::from(duration.width())).max(0.),
    );
    // The chip without a title: both paddings, the gap and the duration.
    let chrome = 2. * pad + gap + f32::from(duration.width());
    let natural_width = chrome + f32::from(natural.width());
    let list = frame.window_rect(media_layout.list);
    let inset = theme::SPACE_2;
    let (title, width, left) =
        match ghost_span(list, frame.bounds, natural_width, chrome, gap, inset) {
            // Beside the list, the title as the row itself would show it.
            Some((left, width)) if width >= natural_width => (natural, px(width), px(left)),
            // Beside the list, on the roomier side, the title fitted to the room.
            Some((left, width)) => (
                fitted_line(window, &track.title, title_style, (width - chrome).max(0.)),
                px(width),
                px(left),
            ),
            // Neither side has the room: over the list.
            None => {
                let width = px(natural_width);
                let left = (gesture.pointer.x - width / 2.)
                    .min(list.right() - width)
                    .max(list.left())
                    .min(frame.bounds.right() - width - px(inset))
                    .max(frame.bounds.left() + px(inset));
                (natural, width, left)
            }
        };
    let top = (gesture.pointer.y - height / 2.)
        .max(frame.bounds.top() + px(inset))
        .min(frame.bounds.bottom() - height - px(inset));
    let bounds = Bounds::new(point(left, top), size(width, height));
    let text_top = top + (height - px(font + 2.)) / 2.;
    for piece in carve(bounds, overlays) {
        window.with_content_mask(Some(ContentMask { bounds: piece }), |window| {
            window.paint_quad(PaintQuad {
                bounds: piece,
                corner_radii: (theme::RADIUS_SM * scale).into(),
                background: theme::SURFACE_4.into(),
                border_widths: theme::HAIRLINE_W.into(),
                border_color: tint,
                border_style: BorderStyle::default(),
            });
            let _ = title.paint(
                point(bounds.left() + px(pad), text_top),
                px(font + 2.),
                TextAlign::Left,
                None,
                window,
                cx,
            );
            let _ = duration.paint(
                point(bounds.right() - px(gap) - duration.width(), text_top),
                px(font + 2.),
                TextAlign::Left,
                None,
                window,
                cx,
            );
        });
    }
}

#[cfg(test)]
mod tests {
    // Not `use super::*`: the glob chain would bind gpui_kit's `test`
    // module here, and a plain `#[test]` would then resolve through it to
    // the gpui runner macro instead of the built-in.
    use super::{drop_line, edge_scroll_speed, edge_scroll_step, ghost_span};
    use crate::ui::theme::card::{MEDIA_ROW_H, MEDIA_ROWS};
    use gpui_kit::{Bounds, point, px, size};
    use std::time::Duration;

    /// A rectangle in window px, by its left, top, right and bottom edges.
    fn rect(left: f32, top: f32, right: f32, bottom: f32) -> Bounds<gpui_kit::Pixels> {
        Bounds::new(
            point(px(left), px(top)),
            size(px(right - left), px(bottom - top)),
        )
    }

    /// The chip sits beside the list window, right first: over no row and
    /// over no drop line for as long as either side has the room. A side too
    /// narrow for the whole title still takes the chip, the wider side first,
    /// at the full width of its room; only a frame without room for even the
    /// chip's chrome on both sides gives it up.
    #[test]
    fn the_ghost_sits_beside_the_list_right_first_and_never_over_it_while_a_side_has_room() {
        // The list window spans x 400..600; the canvas frame is 1080 tall.
        let list = rect(400., 100., 600., 240.);
        let frame = |left: f32, right: f32| rect(left, 0., right, 1080.);
        // Gap and inset are 8 px each: a room is the span between the list
        // and the frame's edge less 16 px.
        //
        // Room on both sides: right of the list, a gap away.
        assert_eq!(
            ghost_span(list, frame(0., 1920.), 150., 60., 8., 8.),
            Some((608., 150.))
        );
        // The frame ends 100 px right of the list: 84 px clear there, too
        // little for the chip — so left.
        assert_eq!(
            ghost_span(list, frame(0., 700.), 150., 60., 8., 8.),
            Some((242., 150.))
        );
        // Both sides too narrow for the whole title: the wider one (right,
        // 144 px clear against 134) takes the chip at the width of its room.
        assert_eq!(
            ghost_span(list, frame(250., 760.), 150., 60., 8., 8.),
            Some((608., 144.))
        );
        // The wider side is the left one here (134 px clear against 24).
        assert_eq!(
            ghost_span(list, frame(250., 640.), 150., 60., 8., 8.),
            Some((258., 134.))
        );
        // Neither side has the chip's chrome: the caller covers the list.
        assert_eq!(ghost_span(list, frame(380., 620.), 150., 60., 8., 8.), None);
        // Exactly the chrome still counts as room.
        assert_eq!(
            ghost_span(list, frame(532., 676.), 150., 60., 8., 8.),
            Some((608., 60.))
        );
    }

    /// The dragged row's own slot spans two boundaries; both are the
    /// original position and draw no line, every other boundary draws the
    /// line on that row's upper edge.
    #[test]
    fn the_drop_line_skips_the_own_slot_and_marks_every_other_boundary() {
        assert_eq!(drop_line(0, 0), None);
        assert_eq!(drop_line(1, 0), None);
        assert_eq!(drop_line(2, 0), Some(2. * MEDIA_ROW_H));
        assert_eq!(drop_line(2, 2), None);
        assert_eq!(drop_line(3, 2), None);
        assert_eq!(drop_line(1, 2), Some(1. * MEDIA_ROW_H));
        assert_eq!(drop_line(4, 2), Some(4. * MEDIA_ROW_H));
    }

    /// The speed is zero in the middle of the window, ramps linearly inside
    /// the edge band, and reaches its top at — and past — the edges.
    #[test]
    fn the_edge_speed_holds_in_the_middle_and_ramps_to_its_top_at_the_edges() {
        let height = MEDIA_ROWS as f32 * MEDIA_ROW_H;
        assert_eq!(edge_scroll_speed(height / 2., height), 0.);
        assert_eq!(edge_scroll_speed(0., height), -120.);
        assert_eq!(edge_scroll_speed(height, height), 120.);
        assert_eq!(edge_scroll_speed(-5., height), -120.);
        assert_eq!(edge_scroll_speed(height + 5., height), 120.);
        // Half the band from an edge, half the speed.
        assert_eq!(edge_scroll_speed(6., height), -60.);
        assert_eq!(edge_scroll_speed(height - 6., height), 60.);
        // The far side of the band is still.
        assert_eq!(edge_scroll_speed(20., height), 0.);
        assert_eq!(edge_scroll_speed(height - 20., height), 0.);
    }

    /// The step is the speed times the elapsed time whatever the frame rate
    /// spells, and a stalled frame advances no more than the cap.
    #[test]
    fn the_step_scales_with_time_and_stops_at_the_cap() {
        // Twelve 60 Hz frames and forty-eight 240 Hz frames both span 200 ms:
        // 24 unscaled px at the top speed.
        let slow = edge_scroll_step(120., Duration::from_secs_f64(1. / 60.)) * 12.;
        let fast = edge_scroll_step(120., Duration::from_secs_f64(1. / 240.)) * 48.;
        assert!((slow - 24.).abs() < 1e-3, "{slow}");
        assert!((fast - 24.).abs() < 1e-3, "{fast}");
        // A half-second stall moves no further than 50 ms would.
        assert_eq!(
            edge_scroll_step(120., Duration::from_millis(500)),
            edge_scroll_step(120., Duration::from_millis(50))
        );
        assert_eq!(edge_scroll_step(120., Duration::ZERO), 0.);
    }
}
