//! The media playlist card's cached paint: the now-playing console (cover
//! tile, title, artist, transport buttons, waveform base), the track rows,
//! the empty-list notice and the footer row, all projected from
//! [`MediaLayout`]'s rects. Everything drawn here lives in the card cache
//! key (`CardMedia`) plus the scroll offset and the row a drag-sort has
//! picked up; clocks, wave peaks and progress, hover reveals and drag
//! ghosts change every frame, so the hot layer paints them and this layer
//! never reads the pointer.

use gpui_kit::{
    App, BorderStyle, Bounds, ContentMask, FontWeight, Hsla, PaintQuad, TransformationMatrix,
    Window, point, px, size,
};
use moiren_i18n::t;

use crate::service::{MediaPhase, PlayMode};
use crate::ui::pages::graph::graph_canvas::{
    CanvasFrame, CardMedia, MediaLayout, MediaPaint, TextLayout,
};
use crate::ui::theme;
use crate::ui::widgets::action_assets::ActionIcon;

use super::shared::{Label, Paint, paint_label, rounded};

/// The unknown marker the console title shares with the clocks and the
/// duration column.
const DASH: &str = "\u{2014}";

pub(in crate::ui) fn paint_media(
    frame: &CanvasFrame,
    media: &CardMedia,
    layout: &MediaLayout,
    state: MediaPaint,
    tint: Hsla,
    paint: Paint<'_>,
    cx: &mut App,
) {
    let Paint { shapes, window } = paint;
    paint_console(
        frame,
        media,
        layout,
        tint,
        Paint {
            shapes: &mut *shapes,
            window: &mut *window,
        },
        cx,
    );
    if !media.tracks.is_empty() {
        paint_track_rows(
            frame,
            media,
            layout,
            state,
            tint,
            Paint {
                shapes: &mut *shapes,
                window: &mut *window,
            },
            cx,
        );
    } else if !media.importing {
        // While an import runs, its per-frame notice belongs to the hot
        // layer; the empty prompt is a cache-key fact and stays here.
        paint_label(
            frame,
            &layout.notice,
            Label {
                text: &t!("No tracks yet. Drop audio files or folders here"),
                family: theme::FONT_UI,
                color: theme::fg::SECONDARY,
                right_aligned: false,
                weight: FontWeight::NORMAL,
            },
            Paint {
                shapes: &mut *shapes,
                window: &mut *window,
            },
            cx,
        );
    }
    paint_footer(
        frame,
        media,
        layout,
        Paint {
            shapes: &mut *shapes,
            window: &mut *window,
        },
        cx,
    );
}

/// The play slot's glyph per phase: ▶ everywhere except while a track is
/// actually sounding, so a stopped, paused or failed slot rests on the same
/// affordance the recorder's resume slot wears. Pure so tests can pin the
/// mapping without a window.
pub(in crate::ui) fn media_play_glyph(phase: MediaPhase) -> &'static str {
    match phase {
        MediaPhase::Stopped | MediaPhase::Paused | MediaPhase::Failed => "player-play",
        MediaPhase::Playing => "player-pause",
    }
}

/// A play mode's icon: the card's mode button and every play-mode option in
/// the inspector wear the same Tabler glyph, so one mode never reads two
/// ways across the two surfaces.
pub(in crate::ui) fn media_mode_icon(mode: PlayMode) -> ActionIcon {
    match mode {
        PlayMode::Sequential => ActionIcon::ArrowBarToRight,
        PlayMode::SingleLoop => ActionIcon::RepeatOnce,
        PlayMode::ListLoop => ActionIcon::Repeat,
        PlayMode::Shuffle => ActionIcon::ArrowsShuffle,
    }
}

/// The mode button's glyph per play mode, spelled like the transport's
/// other chips: the icon's name without `icons/` and `.svg`. It is
/// [`media_mode_icon`] in that spelling. Pure so tests can pin the four
/// names — and that they stay distinct — without a window.
pub(in crate::ui) fn media_mode_glyph(mode: PlayMode) -> &'static str {
    media_mode_icon(mode)
        .path()
        .trim_start_matches("icons/")
        .trim_end_matches(".svg")
}

/// The now-playing console: the cover tile, the title and artist, the
/// transport buttons, and the waveform strip's resting base. Everything
/// here is a cache-key fact (`CardMedia`); the clock on the transport row
/// and the wave's peaks and progress are per-frame values — the hot layer
/// paints them.
fn paint_console(
    frame: &CanvasFrame,
    media: &CardMedia,
    layout: &MediaLayout,
    tint: Hsla,
    paint: Paint<'_>,
    cx: &mut App,
) {
    let Paint { shapes, window } = paint;
    paint_cover_tile(
        frame,
        media,
        layout,
        tint,
        Paint {
            shapes: &mut *shapes,
            window: &mut *window,
        },
        cx,
    );
    // The title names the highlighted track; without one the unknown
    // marker stands in, the same mark the clocks use.
    let title_text = media
        .current
        .and_then(|index| media.tracks.get(index))
        .map(|track| track.title.as_str())
        .unwrap_or(DASH);
    paint_label(
        frame,
        &layout.title,
        Label {
            text: title_text,
            family: theme::FONT_UI,
            color: theme::fg::PRIMARY,
            right_aligned: false,
            weight: FontWeight::SEMIBOLD,
        },
        Paint {
            shapes: &mut *shapes,
            window: &mut *window,
        },
        cx,
    );
    if let Some(artist) = media.console.artist.as_deref() {
        paint_label(
            frame,
            &layout.artist,
            Label {
                text: artist,
                family: theme::FONT_UI,
                color: theme::fg::SECONDARY,
                right_aligned: false,
                weight: FontWeight::NORMAL,
            },
            Paint {
                shapes: &mut *shapes,
                window: &mut *window,
            },
            cx,
        );
    }
    paint_transport_slots(frame, media, layout, tint, &mut *window, cx);
    // The waveform strip's resting base — the meter tracks' window color.
    // The peaks and the seek progress are per-frame values painted on top
    // of it by the hot layer.
    rounded(
        frame.window_rect(layout.wave),
        theme::surface::CANVAS,
        theme::RADIUS_SM * layout.scale,
        &mut *window,
    );
}

/// The console's cover tile: the rounded surface, the highlighted track's
/// decoded cover over it when the analysis carries one, and the default
/// music glyph in the card's tint otherwise — and whenever the image fails
/// to paint, so the tile never shows bare surface where art should be.
fn paint_cover_tile(
    frame: &CanvasFrame,
    media: &CardMedia,
    layout: &MediaLayout,
    tint: Hsla,
    paint: Paint<'_>,
    cx: &mut App,
) {
    let Paint { shapes, window } = paint;
    let scale = layout.scale;
    let tile = frame.window_rect(layout.cover);
    window.paint_quad(PaintQuad {
        bounds: tile,
        corner_radii: (theme::RADIUS_MD * scale).into(),
        background: theme::surface::INTERACTIVE.into(),
        border_widths: 0f32.into(),
        border_color: theme::surface::TRANSPARENT,
        border_style: BorderStyle::default(),
    });
    // The cover is clipped to the same radius the placeholder tile wears, so
    // the tile's shape never changes with its content.
    if let Some(image) = media
        .console
        .cover
        .as_ref()
        .and_then(|cover| shapes.cover_image(cover, window))
        && window
            .paint_image(
                tile,
                tile,
                (theme::RADIUS_MD * scale).into(),
                image,
                0,
                false,
            )
            .is_ok()
    {
        return;
    }
    // The placeholder music glyph fills the tile.
    let glyph_px = px(theme::ICON_LG * scale);
    let inset_x = (tile.size.width - glyph_px) / 2.;
    let inset_y = (tile.size.height - glyph_px) / 2.;
    let _ = window.paint_svg(
        Bounds {
            origin: tile.origin + point(inset_x, inset_y),
            size: size(glyph_px, glyph_px),
        },
        moiren_ui_kit::widgets::ActionIcon::Music.path().into(),
        None,
        TransformationMatrix::unit(),
        tint,
        cx,
    );
}

/// The transport row: prev / play-pause / next / mode, four real buttons in
/// every phase — the hit test answers them the same way, so paint and
/// pointer never drift. An empty list dims the glyphs but keeps the faces;
/// `Playing` lights the play face with the card tint and `Failed` rings it
/// in danger. The clock at the row's right is a per-frame value — the hot
/// layer paints it.
fn paint_transport_slots(
    frame: &CanvasFrame,
    media: &CardMedia,
    layout: &MediaLayout,
    tint: Hsla,
    window: &mut Window,
    cx: &mut App,
) {
    let scale = layout.scale;
    let radius = theme::RADIUS_SM * scale;
    let glyph_px = px(theme::ICON_MD * scale);
    let empty = media.tracks.is_empty();
    let slots = [
        (false, &layout.prev, "player-skip-back"),
        (true, &layout.play, media_play_glyph(media.phase)),
        (false, &layout.next, "player-skip-forward"),
        (false, &layout.mode, media_mode_glyph(media.mode)),
    ];
    for (play, bounds, glyph) in slots {
        let bounds = frame.window_rect(*bounds);
        let face = if play && media.phase == MediaPhase::Playing {
            tint.opacity(theme::ALPHA_SELECTION)
        } else {
            theme::surface::INTERACTIVE
        };
        let stroke = if play && media.phase == MediaPhase::Failed {
            theme::status::DANGER
        } else {
            theme::border::GRIP
        };
        window.paint_quad(PaintQuad {
            bounds,
            corner_radii: radius.into(),
            background: face.into(),
            border_widths: theme::HAIRLINE_W.into(),
            border_color: stroke,
            border_style: BorderStyle::default(),
        });
        let inset = (bounds.size.width - glyph_px) / 2.;
        let _ = window.paint_svg(
            Bounds {
                origin: bounds.origin + point(inset, inset),
                size: size(glyph_px, glyph_px),
            },
            format!("icons/{glyph}.svg").into(),
            None,
            TransformationMatrix::unit(),
            if empty {
                theme::fg::DISABLED
            } else {
                theme::fg::PRIMARY
            },
            cx,
        );
    }
}

/// The list window's rows, clipped to the window and the viewport. The
/// cache layer draws every row's resting look — the current track's tint
/// wash under the row's shared content painter — but not the hover dress
/// nor the handle and remove icons: those appear only under the pointer,
/// which the cache closure cannot see, so the hot layer owns them. Drag
/// ghosts and drop-line indicators are per-frame too.
fn paint_track_rows(
    frame: &CanvasFrame,
    media: &CardMedia,
    layout: &MediaLayout,
    state: MediaPaint,
    tint: Hsla,
    paint: Paint<'_>,
    cx: &mut App,
) {
    let Paint { shapes, window } = paint;
    let MediaPaint { scroll, dragging } = state;
    let scale = layout.scale;
    let radius = theme::RADIUS_SM * scale;
    let rows = media.tracks.len();
    // The window shows the whole rows plus the peeked half of one more, so
    // one row past `MEDIA_ROWS` can straddle the bottom edge; the mask
    // clips the rest. `scroll` is the stored offset, which the shell's
    // render-time sync (`media_card::sync_media_scroll`) keeps inside this
    // list's range — a range starting past the list would paint no row at
    // all.
    let first = (scroll / theme::card::MEDIA_ROW_H) as usize;
    let last = (first + theme::card::MEDIA_ROWS + 1).min(rows);
    let list = frame.window_rect(layout.list);
    let context = MediaRowContext {
        frame,
        media,
        layout,
        scroll,
    };
    window.with_content_mask(Some(ContentMask { bounds: list }), |window| {
        for index in first..last {
            // The dragged row paints through the hot layer as a ghost; the
            // cache leaves its slot empty until the gesture ends.
            if dragging == Some(index) {
                continue;
            }
            let row = layout.row(rows, index, scroll);
            if !row.bounds.intersects(&layout.list) || !row.bounds.intersects(&frame.viewport()) {
                continue;
            }
            if media.current == Some(index) {
                rounded(
                    frame.window_rect(row.bounds),
                    tint.opacity(theme::ALPHA_SELECTION),
                    radius,
                    window,
                );
            }
            #[cfg(feature = "gpui-test")]
            {
                shapes.rows_painted += 1;
            }
            paint_media_row_content(
                context,
                index,
                Paint {
                    shapes: &mut *shapes,
                    window: &mut *window,
                },
                cx,
            );
        }
    });
}

/// The media card paint's shared context: the projected frame, the card's
/// media state, its layout and the list's current offset. The row-level
/// painters take it as one bundle — the argument set otherwise outgrows the
/// lint budget — the same rule the canvas [`Paint`] bundle follows.
#[derive(Clone, Copy)]
pub(in crate::ui::pages::graph) struct MediaRowContext<'a> {
    pub(in crate::ui::pages::graph) frame: &'a CanvasFrame,
    pub(in crate::ui::pages::graph) media: &'a CardMedia,
    pub(in crate::ui::pages::graph) layout: &'a MediaLayout,
    /// The unscaled list offset, the same unit the stored wheel offset uses.
    pub(in crate::ui::pages::graph) scroll: f32,
}

/// One track row's content above its background — the missing-file warning,
/// the title and the duration — in that order. The cached painter calls it
/// right after the row's tint wash; the hot layer calls it right after its
/// translucent hover wash, so the hover dress always sits under everything
/// the row shows. Both share the same shaping cache, so the re-drawn text
/// lands pixel-identical on the cached one and no ghost bleeds through the
/// wash. The playing row's beat bars live in the row's handle slot
/// (`MediaRowLayout::handle`), so every title starts at one left edge and
/// playback never shifts the text — and the current track is marked by its
/// wash alone: a bar at the row's left edge would sit under those bars.
pub(in crate::ui::pages::graph) fn paint_media_row_content(
    context: MediaRowContext<'_>,
    index: usize,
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
    let row = layout.row(media.tracks.len(), index, scroll);
    let scale = layout.scale;
    let track = &media.tracks[index];
    let mut title = row.title;
    if track.missing {
        let (icon, leaded) = warning_lead(row.bounds, title, scale);
        let _ = window.paint_svg(
            frame.window_rect(icon),
            moiren_ui_kit::widgets::ActionIcon::AlertTriangle
                .path()
                .into(),
            None,
            TransformationMatrix::unit(),
            theme::status::WARNING,
            cx,
        );
        title = leaded;
    }
    paint_label(
        frame,
        &title,
        Label {
            text: &track.title,
            family: theme::FONT_UI,
            color: if track.missing {
                theme::fg::DISABLED
            } else {
                theme::fg::PRIMARY
            },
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
        &row.duration,
        Label {
            text: &track.duration,
            family: theme::FONT_MONO,
            color: theme::fg::SECONDARY,
            right_aligned: true,
            weight: FontWeight::NORMAL,
        },
        Paint {
            shapes: &mut *shapes,
            window: &mut *window,
        },
        cx,
    );
}

/// The missing-file warning's lead: the icon's slot at the title column's
/// left edge — vertically centered in the row — and the title column shifted
/// behind it, so the text never starts under the icon. Pure so the paint
/// and the layout pin share one arithmetic.
pub(in crate::ui::pages::graph) fn warning_lead(
    row: Bounds<f32>,
    title: TextLayout,
    scale: f32,
) -> (Bounds<f32>, TextLayout) {
    let icon = theme::ICON_SM * scale;
    let icon_bounds = Bounds::new(
        point(
            title.bounds.origin.x,
            row.origin.y + (row.size.height - icon) / 2.,
        ),
        size(icon, icon),
    );
    let mut leaded = title;
    let shift = icon + theme::SPACE_1 * scale;
    leaded.bounds.origin.x += shift;
    leaded.bounds.size.width = (leaded.bounds.size.width - shift).max(0.);
    (icon_bounds, leaded)
}

/// The footer row: the active playlist chip, the two import buttons and the
/// clear action. Hover lifts are the hot layer's; here only the resting
/// look, with an empty list dimming just the clear action.
fn paint_footer(
    frame: &CanvasFrame,
    media: &CardMedia,
    layout: &MediaLayout,
    paint: Paint<'_>,
    cx: &mut App,
) {
    let Paint { shapes, window } = paint;
    let scale = layout.scale;
    let radius = theme::RADIUS_SM * scale;
    let chip = layout.playlist_chip;
    window.paint_quad(PaintQuad {
        bounds: frame.window_rect(chip),
        corner_radii: radius.into(),
        background: theme::surface::INTERACTIVE.into(),
        border_widths: theme::HAIRLINE_W.into(),
        border_color: theme::border::GRIP,
        border_style: BorderStyle::default(),
    });
    let chevron = theme::ICON_SM * scale;
    let _ = window.paint_svg(
        frame.window_rect(Bounds {
            origin: point(
                chip.origin.x + chip.size.width - theme::SPACE_1 * scale - chevron,
                chip.origin.y + (chip.size.height - chevron) / 2.,
            ),
            size: size(chevron, chevron),
        }),
        moiren_ui_kit::widgets::ActionIcon::ChevronDown
            .path()
            .into(),
        None,
        TransformationMatrix::unit(),
        theme::fg::MUTED,
        cx,
    );
    let label_left = chip.origin.x + theme::SPACE_2 * scale;
    let label_right = chip.origin.x + chip.size.width - chevron - theme::SPACE_1 * scale * 2.;
    paint_label(
        frame,
        &TextLayout::new(
            label_left,
            chip.origin.y + (chip.size.height - theme::TEXT_CAPTION * scale - 2.) / 2.,
            (label_right - label_left).max(0.),
            theme::TEXT_CAPTION * scale,
        ),
        Label {
            text: &media.playlist_name,
            family: theme::FONT_UI,
            color: theme::fg::PRIMARY,
            right_aligned: false,
            weight: FontWeight::NORMAL,
        },
        Paint {
            shapes: &mut *shapes,
            window: &mut *window,
        },
        cx,
    );
    for (bounds, icon) in [
        (&layout.import_files, "playlist-add"),
        (&layout.import_folder, "folder-plus"),
    ] {
        let bounds = frame.window_rect(*bounds);
        let icon_px = px(theme::ICON_SM * scale);
        let inset = (bounds.size.width - icon_px) / 2.;
        let _ = window.paint_svg(
            Bounds {
                origin: bounds.origin + point(inset, inset),
                size: size(icon_px, icon_px),
            },
            format!("icons/{icon}.svg").into(),
            None,
            TransformationMatrix::unit(),
            theme::fg::SECONDARY,
            cx,
        );
    }
    // Clear keeps its hot zone in every state — an empty list only dims it,
    // so the button never teleports under the pointer.
    let color = if media.tracks.is_empty() {
        theme::fg::DISABLED
    } else {
        theme::fg::SECONDARY
    };
    let icon = theme::ICON_SM * scale;
    let _ = window.paint_svg(
        frame.window_rect(Bounds {
            origin: point(
                layout.clear.origin.x,
                layout.clear.origin.y + (layout.clear.size.height - icon) / 2.,
            ),
            size: size(icon, icon),
        }),
        moiren_ui_kit::widgets::ActionIcon::ClearAll.path().into(),
        None,
        TransformationMatrix::unit(),
        color,
        cx,
    );
    let clear_text = t!("Clear list");
    let text_left = layout.clear.origin.x + icon + theme::SPACE_1 * scale;
    paint_label(
        frame,
        &TextLayout::new(
            text_left,
            layout.clear.origin.y
                + (layout.clear.size.height - theme::TEXT_CAPTION * scale - 2.) / 2.,
            (layout.clear.origin.x + layout.clear.size.width - text_left).max(0.),
            theme::TEXT_CAPTION * scale,
        ),
        Label {
            text: &clear_text,
            family: theme::FONT_UI,
            color,
            right_aligned: false,
            weight: FontWeight::NORMAL,
        },
        Paint {
            shapes: &mut *shapes,
            window: &mut *window,
        },
        cx,
    );
}

#[cfg(test)]
#[path = "media_tests.rs"]
mod tests;
