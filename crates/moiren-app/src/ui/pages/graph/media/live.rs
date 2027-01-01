//! The media card's hot paint: the transport clock, the waveform strip's
//! peaks-and-progress fill with its hover and scrub time cursors, the
//! playing row's beat bars, the import progress and the whole hover dress.
//! Every value here is per-frame or pointer-driven — none of it may enter
//! the cached canvas or its key — and the cached layer's closure cannot
//! reach the shell, so this module paints the hover visuals above it. The
//! drag-sort overlay (drop line, list outline, ghost row) lives in
//! `media_drag`; the waveform scrub is the one drag gesture read here
//! directly (its fill and preview, from `seek::Gesture`), everything
//! else keeps to the shared "a gesture owns the pointer" gate.

use std::time::{Instant, SystemTime};

use super::hover::{HandleFade, HandleSlot, handle_mix};
use super::seek;
use super::*;
use crate::service::MediaPhase;
use crate::ui::pages::graph::graph_canvas::{
    CanvasFrame, CanvasNode, CardMedia, MediaControl, MediaLayout, NodeLayout, TextLayout, carve,
};
use crate::ui::pages::graph::graph_canvas_view::MediaRowContext;
use crate::ui::pages::graph::graph_canvas_view::Paint;
use crate::ui::pages::graph::graph_canvas_view::paint_media_row_content;
use crate::ui::presentation::media_duration_text;

/// The unknown marker the duration column and the clocks share.
const DASH: &str = "\u{2014}";

/// The neutral row wash: the application rows' hover face (`surface::HOVER`)
/// kept translucent, because this layer paints over the cached rows and
/// their text — and the current track's tint — must read through it.
const ROW_HOVER: Hsla = Hsla {
    a: 0.6,
    ..theme::surface::HOVER
};

/// The control lift: hover raises the grip gray's alpha over the resting
/// face instead of shifting hue — the same rule the overlay scrollbar's
/// thumb follows (a widget token over a theme token, one step up).
const CONTROL_HOVER: Hsla = Hsla {
    a: 0.35,
    ..theme::border::GRIP
};

/// Clock text, the waveform strip's fill and time cursors, the playing
/// bars and the importing indicator, for every media card the cached canvas
/// shows where it rests. A card a drag is moving is skipped here: the drag
/// path paints it at its live position instead
/// (`page::paint_dragged_entities` → [`paint_card_readouts`]).
pub(in crate::ui::pages::graph) fn paint_readouts(
    frame: &CanvasFrame,
    shell: &StudioShell,
    window: &mut Window,
    cx: &mut Context<StudioShell>,
) {
    // Dragged cards use their translated layout in paint_dragged_entities.
    let dragging = shell.graph_gestures.node_drag.is_some();
    // The HUD overlays live in the cached panel beneath this layer: carve
    // their rects out of every card's mask so the readouts never paint
    // over them.
    let overlays = shell.graph_view.overlays.rects();
    window.with_content_mask(
        Some(ContentMask {
            bounds: frame.bounds,
        }),
        |window| {
            for (index, node) in frame.world.nodes.iter().enumerate() {
                let Some(id) = node.node_id else {
                    continue;
                };
                if dragging && shell.selection.nodes.contains(&id) {
                    continue;
                }
                paint_card_readouts(
                    frame,
                    CardReadouts {
                        node,
                        layout: &frame.nodes[index],
                        resting: Some(index),
                        overlays: &overlays,
                    },
                    shell,
                    window,
                    cx,
                );
            }
        },
    );
}

/// One media card's live content and where it is shown.
pub(in crate::ui::pages::graph) struct CardReadouts<'a> {
    pub(in crate::ui::pages::graph) node: &'a CanvasNode,
    /// The card's layout where this paint shows it: the resting one, or the
    /// translated one of a card drag.
    pub(in crate::ui::pages::graph) layout: &'a NodeLayout,
    /// The card's index among the frame's nodes while it rests in the cached
    /// canvas — a later card may cover it, and its paint leaves the HUD
    /// overlays alone. `None` for a card the hot layer is dragging: that
    /// card sits above every card, whole.
    pub(in crate::ui::pages::graph) resting: Option<usize>,
    /// The HUD overlay rects, grown past their border.
    pub(in crate::ui::pages::graph) overlays: &'a [Bounds<Pixels>],
}

// Test censuses: frames in which a dragged media card's readouts were painted
// at the card's live position, and in which a strip painted on although a
// later card covered the rest of its card (plain comments: rustdoc cannot
// document a macro invocation).
#[cfg(feature = "gpui-test")]
thread_local! {
    static DRAGGED_READOUT_FRAMES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(feature = "gpui-test")]
thread_local! {
    static COVERED_WAVE_FRAMES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many frames painted a dragged media card's readouts (test census).
#[cfg(feature = "gpui-test")]
#[cfg_attr(not(test), allow(dead_code))] // read by tests only
pub(in crate::ui::pages::graph) fn dragged_readout_frames() -> usize {
    DRAGGED_READOUT_FRAMES.with(std::cell::Cell::get)
}

/// How many frames painted a strip a later card left uncovered while it
/// covered the card's clock and list (test census).
#[cfg(feature = "gpui-test")]
#[cfg_attr(not(test), allow(dead_code))] // read by tests only
pub(in crate::ui::pages::graph) fn covered_wave_frames() -> usize {
    COVERED_WAVE_FRAMES.with(std::cell::Cell::get)
}

/// One media card's clock, waveform strip (fill and time cursors), playing
/// bars and importing indicator — the per-frame values the cached canvas
/// cannot hold. The same paint serves a resting card and one a drag is
/// moving, so the console never blanks for the drag's duration: only the
/// layout it reads differs.
pub(in crate::ui::pages::graph) fn paint_card_readouts(
    frame: &CanvasFrame,
    readouts: CardReadouts<'_>,
    shell: &StudioShell,
    window: &mut Window,
    cx: &mut Context<StudioShell>,
) {
    let CardReadouts {
        node,
        layout,
        resting,
        overlays,
    } = readouts;
    let Some(id) = node.node_id else {
        return;
    };
    let Some(media_layout) = layout.media.as_ref() else {
        return;
    };
    let Some(media) = node.media.as_ref() else {
        return;
    };
    if !layout.card.intersects(&frame.viewport()) {
        return;
    }
    // Same rule as the meter tracks: a resting card a later card overlaps
    // stays silent, since its paint would show through the card covering
    // it. Judged per area, because the strip paints inside its own rect
    // and the readouts inside theirs: a later card covering only the strip
    // must not blank the clock, and one covering the clock and list must
    // not blank the strip.
    let covered = |rects: &[&Bounds<f32>]| {
        resting.is_some_and(|index| covered_by_later_card(frame, index, rects))
    };
    let readout_covered = covered(&[
        &media_layout.clock.bounds,
        &media_layout.list,
        &media_layout.notice.bounds,
    ]);
    let wave_covered = covered(&[&media_layout.wave]);
    // The clear confirm face is judged on its own slot: a later card over
    // the clock and list must not blank a confirm face it leaves
    // uncovered, and one over the clear slot alone must not blank the
    // readouts.
    let clear_covered = covered(&[&media_layout.clear]);
    if readout_covered && wave_covered && clear_covered {
        return;
    }
    // Copy the readings out before the masked closures take `cx`: the
    // snapshot borrow must not reach into them.
    let snapshot = &shell.state.read(cx).snapshot;
    let reading = snapshot
        .media
        .iter()
        .find(|entry| entry.node == id)
        .map(|entry| (entry.position_ms, entry.duration_ms));
    let scanned = snapshot
        .media_imports
        .iter()
        .find(|entry| entry.node == id)
        .map_or(0, |entry| entry.scanned);
    // The playing row's handle slot swaps between the beat bars and the
    // grip: while that row is hovered the bars fade out under the grip's
    // arrival and stay hidden at rest, and while the row's own grip fades
    // out (the pointer left) the bars ride back up to full strength. A
    // fade for any other slot must not touch them, so the bars query the
    // fade only while the hover rests on the row or the row's own fade is
    // still on screen.
    let now = Instant::now();
    // The clear confirmation is armed on this very card: the warning face
    // then covers the cached clear button. An expired arming paints
    // nothing — its restore timer is on its way, and until it lands the
    // state is already a no-op for presses.
    let clear_armed = shell
        .graph_view
        .media_clear_confirm
        .is_some_and(|confirm| confirm.node == id && !confirm.expired(now));
    let fade = shell.graph_view.media_handle_fade;
    let hovered_row = shell
        .graph_view
        .hovered_media
        .filter(|(hovered, _)| *hovered == id)
        .and_then(|(_, control)| control.row());
    let hovered_playing = hovered_row.is_some() && hovered_row == media.current;
    let playing_slot = media.current.map(|row| HandleSlot { node: id, row });
    let bars_slot = playing_slot.filter(|slot| {
        hovered_playing || fade.is_some_and(|fade| !fade.settled(now) && fade.slot() == *slot)
    });
    let mix = handle_mix(fade, bars_slot, now);
    let bars_tint = (mix < 1.).then(|| node.tint().opacity(1. - mix));
    let tint = node.tint();
    // The waveform scrub armed on this card, if any: while it holds, its
    // target drives the fill and the drag preview.
    let scrub = shell
        .graph_gestures
        .media_seek
        .filter(|gesture| gesture.node == id);
    // A resting card paints inside its rect minus the HUD overlays. A
    // dragged card paints whole: the drag path draws that card over
    // everything, and holes punched here would show the canvas beneath.
    let card = frame.window_rect(layout.card);
    let pieces: Vec<Bounds<Pixels>> = match resting {
        Some(_) => carve(card, overlays),
        None => {
            #[cfg(feature = "gpui-test")]
            DRAGGED_READOUT_FRAMES.with(|frames| frames.set(frames.get() + 1));
            vec![card]
        }
    };
    for piece in pieces {
        window.with_content_mask(Some(ContentMask { bounds: piece }), |window| {
            if !readout_covered {
                paint_readout(frame, media, media_layout, reading, scanned, window, cx);
                if let Some(tint) = bars_tint {
                    paint_playing_bars(
                        frame,
                        media,
                        media_layout,
                        frame.media_scroll(id),
                        tint,
                        window,
                    );
                }
            }
            if !wave_covered {
                #[cfg(feature = "gpui-test")]
                if readout_covered {
                    COVERED_WAVE_FRAMES.with(|frames| frames.set(frames.get() + 1));
                }
                paint_wave(
                    frame,
                    media,
                    media_layout,
                    tint,
                    reading,
                    scrub.map(|gesture| gesture.target_ms),
                    window,
                );
                if let Some(gesture) = scrub {
                    paint_seek_cursor(frame, media_layout, gesture.target_ms, window, cx);
                }
            }
            if clear_armed && !clear_covered {
                paint_clear_confirm(frame, media_layout, window, cx);
            }
        });
    }
}

/// Whether a card painted after `index` overlaps any of `rects`: the hot
/// layer paints above every cached card, so a card under a later card's
/// footprint must stay silent — its paint would show through the card
/// covering it.
fn covered_by_later_card(frame: &CanvasFrame, index: usize, rects: &[&Bounds<f32>]) -> bool {
    frame.world.nodes[index + 1..]
        .iter()
        .zip(&frame.nodes[index + 1..])
        .any(|(_, later)| rects.iter().any(|rect| later.card.intersects(rect)))
}

/// Hover highlights (row, handle, remove, control slots), the waveform
/// strip's time cursor, plus a grip still fading out on a row the pointer
/// has left. The hover's tooltip left this layer for the page's
/// managed-tooltip overlay (`media_tooltip`), driven by the same hit
/// tracking from the pointer reports.
pub(in crate::ui::pages::graph) fn paint_interaction(
    frame: &CanvasFrame,
    shell: &StudioShell,
    window: &mut Window,
    cx: &mut Context<StudioShell>,
) {
    // A gesture owns the pointer; the drag-sort ghost task paints instead.
    if shell.drag_active() {
        return;
    }
    let now = Instant::now();
    let hovered = shell.graph_view.hovered_media;
    let hovered_slot =
        hovered.and_then(|(node, control)| control.row().map(|row| HandleSlot { node, row }));
    // The fade names its slot, so a grip whose row the pointer just left
    // keeps animating here even with no hovered control at all. The
    // hovered row itself never rides this path: its dress below carries
    // that very fade.
    if let Some(fade) = shell.graph_view.media_handle_fade
        && !fade.settled(now)
        && Some(fade.slot()) != hovered_slot
    {
        paint_fading_grip(frame, shell, fade, now, window, cx);
    }
    let Some((id, control)) = hovered else {
        return;
    };
    // The hover is tracked on the topmost card under the pointer (the hit
    // test walks paint order in reverse), so resolve the same way.
    let Some(index) = frame
        .world
        .nodes
        .iter()
        .rposition(|node| node.node_id == Some(id))
    else {
        return;
    };
    let node = &frame.world.nodes[index];
    let layout = &frame.nodes[index];
    let Some(media) = node.media.as_ref() else {
        return;
    };
    let Some(media_layout) = layout.media.as_ref() else {
        return;
    };
    if !layout.card.intersects(&frame.viewport()) {
        return;
    }
    // The waveform strip's hover is a time cursor with its bubble, not a
    // lift: `control_slot` answers None for the strip on purpose, and the
    // shared hover quad would wash the whole strip. Without a known track
    // length the strip says nothing.
    if control == MediaControl::Seek {
        let Some(duration_ms) = shell
            .state
            .read(cx)
            .snapshot
            .media
            .iter()
            .find(|entry| entry.node == id)
            .and_then(|entry| entry.duration_ms)
        else {
            return;
        };
        let wave = frame.window_rect(media_layout.wave);
        let fraction = ((f32::from(window.mouse_position().x) - f32::from(wave.origin.x))
            / f32::from(wave.size.width))
        .clamp(0., 1.);
        let overlays = shell.graph_view.overlays.rects();
        let pieces = carve(frame.window_rect(layout.card), &overlays);
        let time_ms = seek::target_ms(fraction, duration_ms);
        window.with_content_mask(
            Some(ContentMask {
                bounds: frame.bounds,
            }),
            |window| {
                for piece in pieces {
                    window.with_content_mask(Some(ContentMask { bounds: piece }), |window| {
                        paint_seek_cursor(frame, media_layout, time_ms, window, cx);
                    });
                }
            },
        );
        return;
    }
    // An armed clear confirmation replaces the clear slot's hover dress
    // (lift plus brightened glyphs): the warning face *is* the highlight,
    // and the translucent gray over it would read as two states at once.
    if control == MediaControl::Clear
        && shell
            .graph_view
            .media_clear_confirm
            .is_some_and(|confirm| confirm.node == id && !confirm.expired(now))
    {
        return;
    }
    // The grip's alpha rides the handle crossfade: this painter only runs
    // on the hovered slot, so the query names it — a fresh pointer landing
    // fades the grip in from where the fade stands, and a hover set
    // without a fade (the resting state) shows it at full strength. The
    // remove affordance rides the same share: both icons are this row's
    // hover-only dress.
    let alpha = handle_mix(shell.graph_view.media_handle_fade, hovered_slot, now);
    let grip = theme::fg::PRIMARY.opacity(alpha);
    let remove = theme::fg::SECONDARY.opacity(alpha);
    let overlays = shell.graph_view.overlays.rects();
    let pieces = carve(frame.window_rect(layout.card), &overlays);
    let context = MediaRowContext {
        frame,
        media,
        layout: media_layout,
        scroll: frame.media_scroll(id),
    };
    window.with_content_mask(
        Some(ContentMask {
            bounds: frame.bounds,
        }),
        |window| {
            // The dress re-draws the hovered row's content above its wash
            // through the cached paint's shaping cache, so the re-drawn
            // glyphs land exactly on the cached ones.
            let mut shapes = shell.graph_view.shapes.borrow_mut();
            for piece in pieces {
                window.with_content_mask(Some(ContentMask { bounds: piece }), |window| {
                    paint_hover_dress(
                        context,
                        control,
                        grip,
                        remove,
                        Paint {
                            shapes: &mut shapes,
                            window,
                        },
                        cx,
                    );
                });
            }
        },
    );
}

/// Pure function: the transport clock's "m:ss / m:ss", or the "h:mm:ss"
/// pair once a reading passes an hour. Both sides go through
/// [`media_duration_text`] — the one clock the track list and the inspector
/// already spell — so a long track reads the same on every media surface
/// instead of accumulating minutes here. An unknown total is "m:ss / —";
/// no reading at all is "—".
pub(in crate::ui::pages::graph) fn media_clock_text(
    position_ms: Option<u32>,
    total_ms: Option<u32>,
) -> String {
    let Some(position_ms) = position_ms else {
        return DASH.into();
    };
    let position = media_duration_text(Some(clock_seconds(position_ms)));
    let total = media_duration_text(total_ms.map(clock_seconds));
    format!("{position} / {total}")
}

/// The waveform bubble's reading: the same clock the transport row spells,
/// so the hover cursor and the clock agree about a long track's position.
fn seek_time_text(time_ms: u32) -> String {
    media_duration_text(Some(clock_seconds(time_ms)))
}

/// Whole seconds of a millisecond reading — the unit
/// [`media_duration_text`] takes.
fn clock_seconds(ms: u32) -> u64 {
    u64::from(ms) / 1000
}

/// Where a running import reports on a card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ImportSlot {
    /// The loader and the scan count across the notice line.
    Notice,
    /// The same line standing in for the clock: an idle line is not
    /// reading it.
    ClockLine,
    /// The loader alone at the clock's free end: a sounding track keeps
    /// its clock, which is the reading the listener watches.
    Loader,
}

/// A running import's slot. The notice line is the empty list's prompt
/// row; once tracks fill that window the same line would sit on top of
/// them, so the progress moves to the transport row. Pure so the rule
/// carries its own assertions.
fn import_slot(media: &CardMedia) -> Option<ImportSlot> {
    if !media.importing {
        return None;
    }
    if media.tracks.is_empty() {
        Some(ImportSlot::Notice)
    } else if media.phase == MediaPhase::Playing {
        Some(ImportSlot::Loader)
    } else {
        Some(ImportSlot::ClockLine)
    }
}

/// The transport row's readout: the clock, or the import progress while
/// an import runs — where, per [`import_slot`].
fn paint_readout(
    frame: &CanvasFrame,
    media: &CardMedia,
    media_layout: &MediaLayout,
    reading: Option<(u32, Option<u32>)>,
    scanned: usize,
    window: &mut Window,
    cx: &mut App,
) {
    match import_slot(media) {
        Some(ImportSlot::Notice) => paint_import_notice(frame, media_layout, scanned, window, cx),
        Some(ImportSlot::ClockLine) => {
            paint_import_clock_line(frame, media_layout, scanned, window, cx)
        }
        slot => {
            paint_clock(frame, media, media_layout, reading, window, cx);
            if slot == Some(ImportSlot::Loader) {
                paint_loader(frame, &media_layout.clock, media_layout.scale, window, cx);
            }
        }
    }
}

/// The waveform strip's per-frame content over its cached base: one column
/// per analysis peak — played columns in the card's tint, the rest faint —
/// or, without peaks, a thin progress line in the same two colors. The
/// fraction follows the scrub's target while a drag holds, the reported
/// position otherwise. No reading, or a track of unknown length, leaves the
/// strip to its cached base.
fn paint_wave(
    frame: &CanvasFrame,
    media: &CardMedia,
    media_layout: &MediaLayout,
    tint: Hsla,
    reading: Option<(u32, Option<u32>)>,
    scrub_target_ms: Option<u32>,
    window: &mut Window,
) {
    let Some((position_ms, Some(duration_ms))) = reading else {
        return;
    };
    let fraction = match scrub_target_ms {
        Some(target_ms) => target_ms as f32 / duration_ms as f32,
        None => position_ms as f32 / duration_ms as f32,
    }
    .clamp(0., 1.);
    let wave = frame.window_rect(media_layout.wave);
    let left = f32::from(wave.origin.x);
    let top = f32::from(wave.origin.y);
    let width = f32::from(wave.size.width);
    let height = f32::from(wave.size.height);
    let played_x = left + fraction * width;
    window.with_content_mask(Some(ContentMask { bounds: wave }), |window| {
        let peaks = media.console.peaks.as_deref().unwrap_or(&[]);
        if peaks.is_empty() {
            // No analysis (yet, or ever): a 2px progress line, vertically
            // centered, carries the fill alone.
            let line_y = top + (height - 2.) / 2.;
            for (x, w, color) in [
                (left, fraction * width, tint),
                (played_x, width - fraction * width, theme::fg::MUTED),
            ] {
                if w <= 0. {
                    continue;
                }
                window.paint_quad(PaintQuad {
                    bounds: Bounds::new(point(px(x), px(line_y)), size(px(w), px(2.))),
                    corner_radii: 0f32.into(),
                    background: color.into(),
                    border_widths: 0f32.into(),
                    border_color: theme::surface::TRANSPARENT,
                    border_style: BorderStyle::default(),
                });
            }
            return;
        }
        let pitch = width / peaks.len() as f32;
        // A pitch under 2 px keeps the full pitch as the bar width, so the
        // columns tile the strip without gaps at this zoom.
        let bar_w = if pitch < 2. {
            pitch
        } else {
            (pitch - 1.).max(1.)
        };
        for (index, &peak) in peaks.iter().enumerate() {
            let bar_h = (peak as f32 / 255. * (height - 2.)).max(1.);
            let center = left + (index as f32 + 0.5) * pitch;
            let color = if center < played_x {
                tint
            } else {
                theme::fg::MUTED
            };
            window.paint_quad(PaintQuad {
                bounds: Bounds::new(
                    point(px(center - bar_w / 2.), px(top + (height - bar_h) / 2.)),
                    size(px(bar_w), px(bar_h)),
                ),
                corner_radii: 0f32.into(),
                background: color.into(),
                border_widths: 0f32.into(),
                border_color: theme::surface::TRANSPARENT,
                border_style: BorderStyle::default(),
            });
        }
    });
}

/// The time cursor over the waveform strip: a 1px vertical line at the
/// pointer with a small bubble naming the position it stands for. The
/// hovered strip and the scrub drag share it — only the spelled time
/// differs. The line clamps into the strip; the bubble hangs inside its
/// top edge, clamped horizontally like the line. Its text and padding
/// scale with the card, like every other label on it, so the bubble keeps
/// its place inside the strip at every zoom.
fn paint_seek_cursor(
    frame: &CanvasFrame,
    media_layout: &MediaLayout,
    time_ms: u32,
    window: &mut Window,
    cx: &mut App,
) {
    let wave = frame.window_rect(media_layout.wave);
    let left_edge = f32::from(wave.origin.x);
    let right_edge = left_edge + f32::from(wave.size.width);
    let x = f32::from(window.mouse_position().x).clamp(left_edge, (right_edge - 1.).max(left_edge));
    window.paint_quad(PaintQuad {
        bounds: Bounds::new(point(px(x), wave.origin.y), size(px(1.), wave.size.height)),
        corner_radii: 0f32.into(),
        background: theme::fg::PRIMARY.into(),
        border_widths: 0f32.into(),
        border_color: theme::surface::TRANSPARENT,
        border_style: BorderStyle::default(),
    });
    let scale = media_layout.scale;
    let font = theme::TEXT_XS * scale;
    let line_h = (theme::TEXT_XS + 2.) * scale;
    let text = seek_time_text(time_ms);
    let line = shape(
        window,
        &text,
        Style {
            size: font,
            family: theme::FONT_MONO,
            weight: FontWeight::NORMAL,
            color: theme::fg::PRIMARY,
        },
    );
    let pad_x = 4. * scale;
    let pad_y = 2. * scale;
    let bubble_w = f32::from(line.width()) + 2. * pad_x;
    let bubble_h = line_h + 2. * pad_y;
    let bubble_left = (x - bubble_w / 2.).clamp(left_edge, (right_edge - bubble_w).max(left_edge));
    let top = f32::from(wave.origin.y) + pad_y;
    window.paint_quad(PaintQuad {
        bounds: Bounds::new(
            point(px(bubble_left), px(top)),
            size(px(bubble_w), px(bubble_h)),
        ),
        corner_radii: (theme::RADIUS_SM * scale).into(),
        background: theme::surface::OVERLAY.into(),
        border_widths: theme::HAIRLINE_W.into(),
        border_color: theme::border::GRIP,
        border_style: BorderStyle::default(),
    });
    let _ = line.paint(
        point(px(bubble_left + pad_x), px(top + pad_y)),
        px(line_h),
        TextAlign::Left,
        None,
        window,
        cx,
    );
}

/// The loader glyph at the transport clock's free (left) end.
fn paint_loader(
    frame: &CanvasFrame,
    clock: &TextLayout,
    scale: f32,
    window: &mut Window,
    cx: &mut App,
) {
    let icon = theme::ICON_SM * scale;
    paint_icon(
        frame,
        Bounds::new(
            point(
                clock.bounds.origin.x,
                clock.bounds.origin.y + (clock.bounds.size.height - icon) / 2.,
            ),
            size(icon, icon),
        ),
        moiren_ui_kit::widgets::ActionIcon::Loader.path(),
        theme::fg::SECONDARY,
        scale,
        window,
        cx,
    );
}

/// The transport row's right-aligned clock. Colors follow the recording
/// clocks: a real reading wears the phase color and the bare unknown
/// marker drops to the faint gray.
///
/// The slot was drawn for the "m:ss / m:ss" pair; the hour pair on both
/// sides outgrows it on this card (the right rail leaves the clock 95 px
/// at the 10 px face, while "1:00:00 / 1:00:00" shapes to about 100 px).
/// An over-wide reading therefore shrinks to its slot instead of running
/// over the mode button or losing digits to an ellipsis: the whole
/// reading is the point of a clock.
fn paint_clock(
    frame: &CanvasFrame,
    media: &CardMedia,
    media_layout: &MediaLayout,
    reading: Option<(u32, Option<u32>)>,
    window: &mut Window,
    cx: &mut App,
) {
    let text = reading.map_or_else(
        || fallback_clock(media),
        |(position_ms, total_ms)| media_clock_text(Some(position_ms), total_ms),
    );
    let color = if text == DASH {
        theme::fg::MUTED
    } else if media.phase == MediaPhase::Playing {
        theme::fg::PRIMARY
    } else {
        theme::fg::SECONDARY
    };
    let clock = &media_layout.clock;
    let rect = frame.window_rect(clock.bounds);
    let style = |size| Style {
        size,
        family: theme::FONT_MONO,
        weight: FontWeight::SEMIBOLD,
        color,
    };
    let mut line = shape(window, &text, style(clock.font_size));
    let mut line_height = clock.line_height;
    let available = f32::from(rect.size.width);
    if let Some(size) = shrunk_clock_face(clock.font_size, available, f32::from(line.width())) {
        line = shape(window, &text, style(size));
        line_height = size + 2.;
    }
    let top = rect.origin.y + (rect.size.height - px(line_height)) * 0.5;
    let _ = line.paint(
        point(rect.origin.x + rect.size.width - line.width(), top),
        px(line_height),
        TextAlign::Left,
        None,
        window,
        cx,
    );
}

/// The face an over-wide clock reading shrinks to, or `None` while the
/// shaped reading fits its slot. Pure so the rule carries its own
/// assertions; the slot's own width is the bound, and a slot with no width
/// left (a card squeezed by the layout) keeps the layout's face.
fn shrunk_clock_face(size: f32, available: f32, shaped: f32) -> Option<f32> {
    (available > 0. && shaped > available).then_some(size * available / shaped)
}

/// No playback reading yet: a selected track with a known length shows
/// "0:00 / " and the card's preformatted duration (itself the duration
/// clock's shape, hour form included); anything less certain falls back to
/// the bare marker.
fn fallback_clock(media: &CardMedia) -> String {
    media
        .current
        .and_then(|index| media.tracks.get(index))
        .map(|track| format!("0:00 / {}", track.duration))
        .filter(|text| !text.ends_with(DASH))
        .unwrap_or_else(|| DASH.into())
}

/// The playing row's beat bars, in the row's handle slot — the grip and the
/// bars share one icon position, so every title keeps its left edge and the
/// slot's content swaps under the pointer. They ride this overlay's frame
/// demand — none of their own — and read the wall clock like the
/// recording blink, so the phase never depends on paint timing.
fn paint_playing_bars(
    frame: &CanvasFrame,
    media: &CardMedia,
    media_layout: &MediaLayout,
    scroll: f32,
    tint: Hsla,
    window: &mut Window,
) {
    if media.phase != MediaPhase::Playing {
        return;
    }
    let Some(index) = media.current else {
        return;
    };
    let row = media_layout.row(media.tracks.len(), index, scroll);
    if !row.bounds.intersects(&media_layout.list) || !row.bounds.intersects(&frame.viewport()) {
        return;
    }
    let scale = media_layout.scale;
    let width = theme::ACCENT_BAR_W * scale;
    let gap = theme::SPACE_0_5 * scale;
    // The three-bar group centers inside the row's handle column.
    let group = 3. * width + 2. * gap;
    let start = row.handle.origin.x + (row.handle.size.width - group) / 2.;
    let seconds = wall_seconds();
    // Strictly inside the list window (the mask intersects the caller's
    // card piece): a half-scrolled row's bars must not spill into the
    // transport row or the footer.
    let list = frame.window_rect(media_layout.list);
    window.with_content_mask(Some(ContentMask { bounds: list }), |window| {
        for (position, fraction) in beat_bar_fractions(seconds).into_iter().enumerate() {
            let height = row.bounds.size.height * (0.25 + 0.5 * fraction);
            let bounds = Bounds::new(
                point(
                    start + position as f32 * (width + gap),
                    row.bounds.origin.y + (row.bounds.size.height - height) / 2.,
                ),
                size(width, height),
            );
            window.paint_quad(PaintQuad {
                bounds: frame.window_rect(bounds),
                corner_radii: (width / 2.).into(),
                background: tint.into(),
                border_widths: 0f32.into(),
                border_color: theme::surface::TRANSPARENT,
                border_style: BorderStyle::default(),
            });
        }
    });
}

/// Wall-clock seconds within the minute: the bars' wave is periodic and
/// the minute wrap lands on whole cycles, so its phase never jumps.
fn wall_seconds() -> f32 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0., |since| {
            (since.as_secs() % 60) as f32 + since.subsec_micros() as f32 / 1e6
        })
}

/// The three bars' heights as fractions of the row: a 1 Hz wave staggered
/// across the bars. Pure so the shape carries its own assertions.
fn beat_bar_fractions(seconds: f32) -> [f32; 3] {
    let wave = |offset: f32| 0.5 + 0.5 * f32::sin(std::f32::consts::TAU * (seconds + offset));
    [wave(0.), wave(-0.2), wave(-0.4)]
}

/// The import progress text. The count rides the app snapshot; a card
/// whose import entry has not landed yet shows zero.
fn import_text(scanned: usize) -> String {
    t!("Importing… %{scanned}", scanned = scanned).into_owned()
}

/// The import progress line in the notice slot: the loader glyph and the
/// scan count.
fn paint_import_notice(
    frame: &CanvasFrame,
    media_layout: &MediaLayout,
    scanned: usize,
    window: &mut Window,
    cx: &mut App,
) {
    let scale = media_layout.scale;
    let notice = &media_layout.notice;
    paint_loader(frame, notice, scale, window, cx);
    let shift = theme::ICON_SM * scale + theme::SPACE_1 * scale;
    let text = import_text(scanned);
    let rect = TextLayout::new(
        notice.bounds.origin.x + shift,
        notice.bounds.origin.y,
        (notice.bounds.size.width - shift).max(0.),
        notice.font_size,
    );
    paint_text(
        frame,
        &rect,
        Label {
            text: &text,
            family: theme::FONT_UI,
            weight: FontWeight::NORMAL,
            color: theme::fg::SECONDARY,
        },
        window,
        cx,
    );
}

/// The import progress line standing in for the clock: the loader and the
/// count closing the transport row, the count cut through an ellipsis
/// when the slot is too short for it.
fn paint_import_clock_line(
    frame: &CanvasFrame,
    media_layout: &MediaLayout,
    scanned: usize,
    window: &mut Window,
    cx: &mut App,
) {
    let scale = media_layout.scale;
    let clock = &media_layout.clock;
    let icon = theme::ICON_SM * scale;
    let gap = theme::SPACE_1 * scale;
    let line = fitted_line(
        window,
        &import_text(scanned),
        Style {
            size: clock.font_size,
            family: theme::FONT_UI,
            weight: FontWeight::NORMAL,
            color: theme::fg::SECONDARY,
        },
        clock.bounds.size.width - icon - gap,
    );
    let slot = frame.window_rect(clock.bounds);
    let _ = line.paint(
        point(
            slot.origin.x + slot.size.width - line.width(),
            slot.origin.y,
        ),
        px(clock.line_height),
        TextAlign::Left,
        None,
        window,
        cx,
    );
    // Layout and window pixels are one-to-one here (`window_rect` only
    // shifts the origin), so the measured line places the loader.
    paint_loader(
        frame,
        &TextLayout::new(
            clock.bounds.origin.x + clock.bounds.size.width - f32::from(line.width()) - gap - icon,
            clock.bounds.origin.y,
            icon,
            clock.font_size,
        ),
        scale,
        window,
        cx,
    );
}

/// The hovered card's dress: the row wash with its re-drawn content, grip
/// and remove icons (one shared alpha: both are the row's hover-only
/// dress), or the hovered control's lift with its brightened glyphs. The
/// wash sits under everything the row shows — the row's own painter
/// re-draws its content above it through the shared shaping cache — and
/// the whole row dress clips to the list window, so a half-scrolled row
/// never spills into the transport row or the footer. The cache layer
/// never draws the grip or the remove affordance — they exist only under
/// the pointer, which its closures cannot see.
fn paint_hover_dress(
    context: MediaRowContext<'_>,
    control: MediaControl,
    grip: Hsla,
    remove: Hsla,
    paint: Paint<'_>,
    cx: &mut App,
) {
    let MediaRowContext {
        frame,
        media,
        layout,
        scroll,
    } = context;
    let Paint { shapes, window } = paint;
    let scale = layout.scale;
    let radius = theme::RADIUS_SM * scale;
    if let Some(index) = control.row() {
        if index >= media.tracks.len() {
            return;
        }
        let row = layout.row(media.tracks.len(), index, scroll);
        // Only a row the pointer could actually have hit: scrolled-out rows
        // keep their rects, but they are not on screen to dress.
        if !row.bounds.intersects(&layout.list) || !row.bounds.intersects(&frame.viewport()) {
            return;
        }
        let bounds = frame.window_rect(row.bounds);
        let list = frame.window_rect(layout.list);
        window.with_content_mask(Some(ContentMask { bounds: list }), |window| {
            window.paint_quad(PaintQuad {
                bounds,
                corner_radii: radius.into(),
                background: ROW_HOVER.into(),
                border_widths: 0f32.into(),
                border_color: theme::surface::TRANSPARENT,
                border_style: BorderStyle::default(),
            });
            // The translucent wash went over the cached row; the row's own
            // painter re-draws its content above it, so the warning, the
            // title and the duration all read at full strength.
            paint_media_row_content(
                context,
                index,
                Paint {
                    shapes: &mut *shapes,
                    window: &mut *window,
                },
                cx,
            );
            paint_icon(
                frame,
                row.handle,
                moiren_ui_kit::widgets::ActionIcon::GripVertical.path(),
                grip,
                scale,
                window,
                cx,
            );
            paint_icon(
                frame,
                row.remove,
                moiren_ui_kit::widgets::ActionIcon::Cancel.path(),
                remove,
                scale,
                window,
                cx,
            );
        });
        return;
    }
    let Some(slot) = control_slot(layout, control) else {
        return;
    };
    window.paint_quad(PaintQuad {
        bounds: frame.window_rect(slot),
        corner_radii: radius.into(),
        background: CONTROL_HOVER.into(),
        border_widths: 0f32.into(),
        border_color: theme::surface::TRANSPARENT,
        border_style: BorderStyle::default(),
    });
    // The dimmed resting glyphs give way to their hover colors; the
    // footer's import buttons and the clear action carry the text too.
    match control {
        MediaControl::ImportFiles => {
            paint_icon(
                frame,
                layout.import_files,
                moiren_ui_kit::widgets::ActionIcon::PlaylistAdd.path(),
                theme::fg::PRIMARY,
                scale,
                window,
                cx,
            );
        }
        MediaControl::ImportFolder => {
            paint_icon(
                frame,
                layout.import_folder,
                moiren_ui_kit::widgets::ActionIcon::FolderPlus.path(),
                theme::fg::PRIMARY,
                scale,
                window,
                cx,
            );
        }
        MediaControl::Clear => paint_clear_hover(frame, layout, window, cx),
        _ => {}
    }
}

/// A grip whose slot is still fading out after the pointer left its row:
/// the handle and the remove icon ride the fade down above the cached
/// rows — no wash, no re-drawn row content, the cached pixels stay
/// underneath. The dress clips to the card's list window the way the
/// hovered row does, and stays off entirely once the row scrolled out,
/// the card left the viewport, or a later card covered the list window
/// (this layer paints above every cached card, so it would show through
/// the covering one).
fn paint_fading_grip(
    frame: &CanvasFrame,
    shell: &StudioShell,
    fade: HandleFade,
    now: Instant,
    window: &mut Window,
    cx: &mut App,
) {
    let slot = fade.slot();
    // The hover was tracked on the topmost card under the pointer (the
    // hit test walks paint order in reverse), so resolve the same way.
    let Some(index) = frame
        .world
        .nodes
        .iter()
        .rposition(|node| node.node_id == Some(slot.node))
    else {
        return;
    };
    let node = &frame.world.nodes[index];
    let layout = &frame.nodes[index];
    let Some(media) = node.media.as_ref() else {
        return;
    };
    let Some(media_layout) = layout.media.as_ref() else {
        return;
    };
    if slot.row >= media.tracks.len() {
        return;
    }
    if !layout.card.intersects(&frame.viewport()) {
        return;
    }
    let row = media_layout.row(media.tracks.len(), slot.row, frame.media_scroll(slot.node));
    // Only a row still on screen: scrolled-out rows keep their rects, but
    // there is nothing left to fade.
    if !row.bounds.intersects(&media_layout.list) || !row.bounds.intersects(&frame.viewport()) {
        return;
    }
    if covered_by_later_card(frame, index, &[&media_layout.list]) {
        return;
    }
    let alpha = handle_mix(Some(fade), Some(slot), now);
    let overlays = shell.graph_view.overlays.rects();
    let pieces = carve(frame.window_rect(layout.card), &overlays);
    let list = frame.window_rect(media_layout.list);
    window.with_content_mask(
        Some(ContentMask {
            bounds: frame.bounds,
        }),
        |window| {
            for piece in pieces {
                window.with_content_mask(Some(ContentMask { bounds: piece }), |window| {
                    window.with_content_mask(Some(ContentMask { bounds: list }), |window| {
                        paint_icon(
                            frame,
                            row.handle,
                            moiren_ui_kit::widgets::ActionIcon::GripVertical.path(),
                            theme::fg::PRIMARY.opacity(alpha),
                            media_layout.scale,
                            window,
                            cx,
                        );
                        paint_icon(
                            frame,
                            row.remove,
                            moiren_ui_kit::widgets::ActionIcon::Cancel.path(),
                            theme::fg::SECONDARY.opacity(alpha),
                            media_layout.scale,
                            window,
                            cx,
                        );
                    });
                });
            }
        },
    );
}

/// The armed clear action's confirm face: a solid warning fill over the
/// clear slot that completely covers the cached button (icon plus label),
/// with the confirmation question centered on it.
fn paint_clear_confirm(
    frame: &CanvasFrame,
    media_layout: &MediaLayout,
    window: &mut Window,
    cx: &mut App,
) {
    let scale = media_layout.scale;
    let slot = frame.window_rect(media_layout.clear);
    window.paint_quad(PaintQuad {
        bounds: slot,
        corner_radii: (theme::RADIUS_SM * scale).into(),
        background: theme::status::WARNING.into(),
        border_widths: 0f32.into(),
        border_color: theme::surface::TRANSPARENT,
        border_style: BorderStyle::default(),
    });
    let line = confirm_label_line(media_layout.clear.size.width, scale, window);
    // Layout and window pixels are one-to-one here (`window_rect` only
    // shifts the origin), so the local centering offsets place the line.
    let left =
        f32::from(slot.origin.x) + (media_layout.clear.size.width - f32::from(line.width())) / 2.;
    let top = f32::from(slot.origin.y)
        + (media_layout.clear.size.height - (theme::TEXT_CAPTION * scale + 2.)) / 2.;
    let _ = line.paint(
        point(px(left), px(top)),
        px(theme::TEXT_CAPTION * scale + 2.),
        TextAlign::Left,
        None,
        window,
        cx,
    );
}

/// The confirm face's question, shaped for a clear slot `slot_width` wide
/// at `scale`: the caption face in the window's ink, fitted to the slot
/// minus a `SPACE_1` inset on each side.
///
/// The slot is only as wide as the resting "Clear list" button, so the
/// question is one short word — cut to an ellipsis it asks nothing, and
/// the longer phrasings all overrun the slot. The label and the room it
/// gets meet here, where the test measures one against the other.
pub(in crate::ui::pages::graph) fn confirm_label_line(
    slot_width: f32,
    scale: f32,
    window: &Window,
) -> ShapedLine {
    fitted_line(
        window,
        &t!("Clear?"),
        Style {
            size: theme::TEXT_CAPTION * scale,
            family: theme::FONT_UI,
            weight: FontWeight::NORMAL,
            // The window's ink on the amber fill: white, the text color of
            // the accent and danger skins, sinks into a warning fill.
            color: theme::fg::ON_WARNING,
        },
        slot_width - 2. * theme::SPACE_1 * scale,
    )
}

/// The slot rect a control-class hover lifts, `None` for the list window's
/// blank rest (the wheel target), the console block (the managed tooltip
/// names it) and the waveform strip (`paint_interaction` draws its time
/// cursor instead — a lift would wash the whole strip).
fn control_slot(layout: &MediaLayout, control: MediaControl) -> Option<Bounds<f32>> {
    match control {
        MediaControl::Prev => Some(layout.prev),
        MediaControl::PlayPause => Some(layout.play),
        MediaControl::Next => Some(layout.next),
        MediaControl::Mode => Some(layout.mode),
        MediaControl::NowPlaying => None,
        MediaControl::Seek => None,
        MediaControl::PlaylistChip => Some(layout.playlist_chip),
        MediaControl::ImportFiles => Some(layout.import_files),
        MediaControl::ImportFolder => Some(layout.import_folder),
        MediaControl::Clear => Some(layout.clear),
        MediaControl::Handle { .. }
        | MediaControl::Row { .. }
        | MediaControl::Remove { .. }
        | MediaControl::List => None,
    }
}

/// The clear action's hover look, laid out exactly as the cached footer
/// paints it (icon flush left, label after one gap) so the brightened
/// glyphs land on the static ones.
fn paint_clear_hover(frame: &CanvasFrame, layout: &MediaLayout, window: &mut Window, cx: &mut App) {
    let scale = layout.scale;
    let slot = layout.clear;
    let icon = theme::ICON_SM * scale;
    let _ = window.paint_svg(
        frame.window_rect(Bounds::new(
            point(
                slot.origin.x,
                slot.origin.y + (slot.size.height - icon) / 2.,
            ),
            size(icon, icon),
        )),
        moiren_ui_kit::widgets::ActionIcon::ClearAll.path().into(),
        None,
        TransformationMatrix::unit(),
        theme::fg::PRIMARY,
        cx,
    );
    let text = t!("Clear list").into_owned();
    let text_left = slot.origin.x + icon + theme::SPACE_1 * scale;
    let rect = TextLayout::new(
        text_left,
        slot.origin.y + (slot.size.height - theme::TEXT_CAPTION * scale - 2.) / 2.,
        (slot.origin.x + slot.size.width - text_left).max(0.),
        theme::TEXT_CAPTION * scale,
    );
    paint_text(
        frame,
        &rect,
        Label {
            text: &text,
            family: theme::FONT_UI,
            weight: FontWeight::NORMAL,
            color: theme::fg::PRIMARY,
        },
        window,
        cx,
    );
}

/// One centered glyph inside a slot rect (the row's grip and remove, the
/// footer's import buttons).
fn paint_icon(
    frame: &CanvasFrame,
    slot: Bounds<f32>,
    path: &str,
    color: Hsla,
    scale: f32,
    window: &mut Window,
    cx: &mut App,
) {
    let icon = theme::ICON_SM * scale;
    let _ = window.paint_svg(
        frame.window_rect(Bounds::new(
            slot.center() - point(icon / 2., icon / 2.),
            size(icon, icon),
        )),
        path.to_string().into(),
        None,
        TransformationMatrix::unit(),
        color,
        cx,
    );
}

/// The widest prefix of `text` — through the ellipsis — that fits
/// `available`, the same binary search over character boundaries the
/// cached painter's shaping cache runs. Shared with the drag-sort
/// overlay, which shapes its ghost row's two labels the same way.
pub(in crate::ui::pages::graph) fn fitted_line(
    window: &Window,
    text: &str,
    style: Style,
    available: f32,
) -> ShapedLine {
    let line = shape(window, text, style);
    if f32::from(line.width()) <= available {
        return line;
    }
    let boundaries: Vec<usize> = text
        .char_indices()
        .map(|(index, _)| index)
        .chain(std::iter::once(text.len()))
        .collect();
    let mut lower = 0;
    let mut upper = boundaries.len();
    let mut best = shape(window, "…", style);
    while lower < upper {
        let middle = lower + (upper - lower) / 2;
        let candidate = shape(window, &format!("{}…", &text[..boundaries[middle]]), style);
        if f32::from(candidate.width()) <= available {
            best = candidate;
            lower = middle + 1;
        } else {
            upper = middle;
        }
    }
    best
}

/// One label painted straight onto the window at its projected size. The
/// canvas shaping cache (`CanvasShapes::fitted`) is `pub(super)` to the
/// nodes painters, so this hot layer shapes its few short lines directly;
/// each of them is either hover-only or a single short readout.
fn paint_text(
    frame: &CanvasFrame,
    layout: &TextLayout,
    label: Label<'_>,
    window: &mut Window,
    cx: &mut App,
) {
    let rect = frame.window_rect(layout.bounds);
    let line = shape(
        window,
        label.text,
        Style {
            size: layout.font_size,
            family: label.family,
            weight: label.weight,
            color: label.color,
        },
    );
    let left = rect.origin.x;
    let _ = line.paint(
        point(left, rect.origin.y),
        px(layout.line_height),
        TextAlign::Left,
        None,
        window,
        cx,
    );
}

/// One hot-layer label's style, the paint_text argument bundle.
struct Label<'a> {
    text: &'a str,
    family: &'static str,
    weight: FontWeight,
    color: Hsla,
}

/// One straight line of text shaped at an exact pixel size.
fn shape(window: &Window, text: &str, style: Style) -> ShapedLine {
    window.text_system().shape_line(
        text.to_owned().into(),
        px(style.size),
        &[TextRun {
            len: text.len(),
            font: Font {
                weight: style.weight,
                ..font(style.family)
            },
            color: style.color,
            ..TextRun::default()
        }],
        None,
    )
}

/// The type style of one line this layer shapes: an exact pixel size, a
/// theme font family, a weight and a color. Shared with the drag-sort
/// overlay, which shapes its ghost row's two labels with it.
#[derive(Clone, Copy)]
pub(in crate::ui::pages::graph) struct Style {
    pub(in crate::ui::pages::graph) size: f32,
    pub(in crate::ui::pages::graph) family: &'static str,
    pub(in crate::ui::pages::graph) weight: FontWeight,
    pub(in crate::ui::pages::graph) color: Hsla,
}

#[cfg(test)]
mod tests {
    // Not `use super::*`: the glob chain would bind gpui_kit's `test`
    // module here, and a plain `#[test]` would then resolve through it to
    // the gpui runner macro instead of the built-in (the same reason
    // page.rs's blink tests import only the function under test).
    use super::{
        CardMedia, ImportSlot, MediaPhase, beat_bar_fractions, import_slot, media_clock_text,
        seek_time_text, shrunk_clock_face,
    };
    use crate::service::PlayMode;
    use crate::ui::pages::graph::graph_canvas::CardTrack;

    /// An import reports where nothing else reads: the notice line while
    /// the list is empty, the clock's slot once rows fill that line, and
    /// only the loader while a sounding track keeps the clock.
    #[test]
    fn an_import_reports_on_the_readout_slot_nobody_else_is_reading() {
        let media = |phase, tracks, importing| CardMedia {
            phase,
            mode: PlayMode::Sequential,
            playlist_name: String::new(),
            tracks,
            current: None,
            importing,
            console: Default::default(),
        };
        let track = || CardTrack {
            title: "Track".into(),
            duration: "3:00".into(),
            missing: false,
        };
        assert_eq!(
            import_slot(&media(MediaPhase::Stopped, vec![], false)),
            None
        );
        assert_eq!(
            import_slot(&media(MediaPhase::Stopped, vec![], true)),
            Some(ImportSlot::Notice)
        );
        assert_eq!(
            import_slot(&media(MediaPhase::Stopped, vec![track()], true)),
            Some(ImportSlot::ClockLine)
        );
        assert_eq!(
            import_slot(&media(MediaPhase::Playing, vec![track(); 3], true)),
            Some(ImportSlot::Loader)
        );
    }

    #[test]
    fn media_clock_spells_position_and_total_or_the_unknown_markers() {
        assert_eq!(media_clock_text(None, None), "—");
        assert_eq!(media_clock_text(Some(0), None), "0:00 / —");
        assert_eq!(media_clock_text(Some(61_000), Some(180_000)), "1:01 / 3:00");
    }

    #[test]
    fn a_missing_total_keeps_the_position_reading() {
        assert_eq!(media_clock_text(Some(95_000), None), "1:35 / —");
    }

    /// The transport clock and the waveform bubble grow their hours field
    /// at the same boundary: below the whole second 3600 both spell the
    /// "m:ss" shape, and from 3600 on both spell "h:mm:ss" — the shape the
    /// track list and the inspector already use, never accumulated
    /// minutes.
    #[test]
    fn an_hour_long_reading_grows_the_hours_field_on_both_clocks() {
        assert_eq!(
            media_clock_text(Some(3_599_999), Some(3_599_999)),
            "59:59 / 59:59"
        );
        assert_eq!(
            media_clock_text(Some(3_600_000), Some(3_600_000)),
            "1:00:00 / 1:00:00"
        );
        // A two-hour reading carries the hours, not 121 minutes.
        assert_eq!(
            media_clock_text(Some(7_265_000), Some(7_265_000)),
            "2:01:05 / 2:01:05"
        );
        // Each side crosses on its own.
        assert_eq!(
            media_clock_text(Some(3_599_000), Some(3_600_000)),
            "59:59 / 1:00:00"
        );
        assert_eq!(
            media_clock_text(Some(3_600_000), Some(7_265_000)),
            "1:00:00 / 2:01:05"
        );
        // An unknown total keeps its marker whatever the position reads.
        assert_eq!(media_clock_text(Some(3_600_000), None), "1:00:00 / —");
        // The bubble is the same clock: same shapes, same boundary.
        assert_eq!(seek_time_text(59_999), "0:59");
        assert_eq!(seek_time_text(3_599_999), "59:59");
        assert_eq!(seek_time_text(3_600_000), "1:00:00");
        assert_eq!(seek_time_text(7_265_000), "2:01:05");
    }

    /// The clock's face: a reading that fits its slot keeps the layout's
    /// size, and one that outgrows it shrinks by exactly the shortfall, so
    /// the whole reading lands inside the slot instead of over the mode
    /// button.
    #[test]
    fn an_over_wide_clock_reading_shrinks_into_its_slot() {
        assert_eq!(shrunk_clock_face(10., 95., 95.), None);
        assert_eq!(shrunk_clock_face(10., 95., 100.), Some(9.5));
        // A card squeezed to no clock slot keeps the layout's face.
        assert_eq!(shrunk_clock_face(10., 0., 100.), None);
    }

    #[test]
    fn beat_bars_stay_inside_the_row_and_move_staggered_with_time() {
        for seconds in [0., 0.25, 0.5, 1.75, 59.5] {
            for fraction in beat_bar_fractions(seconds) {
                assert!((0.0..=1.0).contains(&fraction));
            }
        }
        let resting = beat_bar_fractions(0.);
        assert_ne!(resting[0], resting[1], "the bars do not move in unison");
        assert_ne!(resting[1], resting[2], "the bars do not move in unison");
        assert_ne!(
            beat_bar_fractions(0.),
            beat_bar_fractions(0.25),
            "the wave advances with time"
        );
    }
}
