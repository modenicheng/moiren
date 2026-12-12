use gpui_kit::{Bounds, point, size};

use super::{Camera, CanvasNode};
use crate::ui::theme;

#[derive(Debug, Clone)]
pub struct TextLayout {
    pub bounds: Bounds<f32>,
    pub font_size: f32,
    pub line_height: f32,
}

impl TextLayout {
    pub(in crate::ui) fn new(left: f32, top: f32, width: f32, font_size: f32) -> Self {
        Self {
            bounds: Bounds {
                origin: point(left, top),
                size: size(width.max(0.), font_size + 2.),
            },
            font_size,
            line_height: font_size + 2.,
        }
    }

    fn project(&self, camera: Camera) -> Self {
        Self {
            bounds: camera.project_rect(self.bounds),
            font_size: self.font_size * camera.zoom,
            line_height: self.line_height * camera.zoom,
        }
    }

    /// Canvas-space shift. Projection is affine, so translating a projected
    /// layout equals projecting the moved node — this is how the hot layer
    /// paints a dragged card without re-projecting anything (audit A-1).
    fn translated(mut self, dx: f32, dy: f32) -> Self {
        self.bounds.origin += point(dx, dy);
        self
    }
}

/// One knob on the body: the dial circle plus its label and value text
/// beside it.
#[derive(Debug, Clone)]
pub struct KnobLayout {
    pub dial: Bounds<f32>,
    pub label: TextLayout,
    pub value: TextLayout,
}

/// A binding chip: the pill's rect with its icon slot, label, and the
/// dropdown affordance at the right edge.
#[derive(Debug, Clone)]
pub struct ChipLayout {
    pub bounds: Bounds<f32>,
    pub icon: Bounds<f32>,
    pub label: TextLayout,
    pub chevron: Bounds<f32>,
    pub opens_details: bool,
}

/// A virtual input row uses disjoint press regions for moving, gain and clip.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ApplicationRowLayout {
    pub bounds: Bounds<f32>,
    pub handle: Bounds<f32>,
    pub icon: Bounds<f32>,
    pub fader: Bounds<f32>,
}

impl ApplicationRowLayout {
    pub fn new(list: Bounds<f32>, scale: f32, row: usize, scroll: f32) -> Self {
        let h = theme::card::APPLICATION_ROW_H * scale;
        let bounds = Bounds::new(
            list.origin
                + point(
                    0.,
                    (row as f32 * theme::card::APPLICATION_ROW_H - scroll) * scale,
                ),
            size(list.size.width, h),
        );
        let handle_w = theme::card::APPLICATION_HANDLE_W * scale;
        let icon_w = theme::card::APPLICATION_ICON_W * scale;
        let text_left = handle_w + icon_w + theme::SPACE_2 * scale;
        Self {
            bounds,
            handle: Bounds::new(bounds.origin, size(handle_w, h)),
            icon: Bounds::new(
                bounds.origin + point(handle_w, (h - icon_w) / 2.),
                size(icon_w, icon_w),
            ),
            fader: Bounds::new(
                bounds.origin + point(text_left, 20. * scale),
                size(
                    bounds.size.width
                        - text_left
                        - (theme::SPACE_2 + theme::card::APPLICATION_CLIP_W) * scale,
                    24. * scale,
                ),
            ),
        }
    }

    /// The same row moved by a canvas-space offset — the move drag's view
    /// of the lifted row, painted under the pointer by the hot layer.
    pub fn translated(self, dx: f32, dy: f32) -> Self {
        Self {
            bounds: self.bounds + point(dx, dy),
            handle: self.handle + point(dx, dy),
            icon: self.icon + point(dx, dy),
            fader: self.fader + point(dx, dy),
        }
    }
}

/// A recorder card's status, two clock rows and transport. Every rect always exists in every
/// phase; which slots carry affordances follows `RecordAction::available`
/// in both the paint and the hit test, and the bar is the single rect the
/// painter fills and strokes.
#[derive(Debug, Clone)]
pub struct RecordingLayout {
    pub dot: Bounds<f32>,
    pub status: TextLayout,
    pub duration: TextLayout,
    pub remaining_label: TextLayout,
    pub remaining: TextLayout,
    /// The transport bar container: the record slot grown by one bar inset
    /// on every side. Derived from the slot constants, so the container and
    /// its slots cannot drift apart.
    pub bar: Bounds<f32>,
    pub record: Bounds<f32>,
    pub pause: Bounds<f32>,
    pub stop: Bounds<f32>,
}

/// Geometry of the media playlist card body. The cached layer, the hot layer
/// and hit testing all read these rects.
#[derive(Debug, Clone)]
pub struct MediaLayout {
    /// The console's square cover tile, at the body's top-left.
    pub cover: Bounds<f32>,
    /// The now-playing block: the title and artist rows from the body top
    /// down to the transport row, the body's full width. The cover tile
    /// overlaps its left part; the hit test judges the tile first.
    pub now_playing: Bounds<f32>,
    /// The console title (the highlighted track's name).
    pub title: TextLayout,
    /// The console artist line, right under the title.
    pub artist: TextLayout,
    /// The transport button row (prev / play / next / mode plus the
    /// right-aligned clock), bottom-aligned with the cover tile.
    pub transport: Bounds<f32>,
    pub prev: Bounds<f32>,
    pub play: Bounds<f32>,
    pub next: Bounds<f32>,
    pub mode: Bounds<f32>,
    /// The time text on the right, "m:ss / m:ss": a per-frame value,
    /// painted by the hot layer only.
    pub clock: TextLayout,
    /// The waveform strip: the body's full width under the console. Its
    /// base track is cached; peaks and progress are per-frame hot-layer
    /// values.
    pub wave: Bounds<f32>,
    /// The track list window (`MEDIA_LIST_H` tall: `MEDIA_ROWS` whole rows
    /// plus the peeked half-row).
    pub list: Bounds<f32>,
    /// The empty-state / importing hint text.
    pub notice: TextLayout,
    pub footer: Bounds<f32>,
    /// The active playlist chip (left: rounded background + list name +
    /// dropdown arrow; opens the playlist menu).
    pub playlist_chip: Bounds<f32>,
    /// Import files (icon only, 20×20).
    pub import_files: Bounds<f32>,
    /// Import folder (icon only, 20×20).
    pub import_folder: Bounds<f32>,
    /// Clear list (icon + text, right-aligned).
    pub clear: Bounds<f32>,
    /// World layout carries 1, a projected layout the camera zoom — the same
    /// convention as [`NodeLayout::scale`], which [`Self::row`] needs to
    /// turn unscaled scroll offsets and row heights into the layout's own
    /// space. [`Self::scroll_limit`] stays unscaled like the offsets.
    pub scale: f32,
}

/// One track row inside the media card's list window: the six-dot drag
/// handle, the title, the right-aligned duration and the remove column.
/// Constructed only by [`MediaLayout::row`]; hit testing reads the rects
/// and the cached painter the texts.
#[derive(Debug, Clone)]
pub struct MediaRowLayout {
    pub bounds: Bounds<f32>,
    pub handle: Bounds<f32>,
    pub title: TextLayout,
    pub duration: TextLayout,
    pub remove: Bounds<f32>,
}

impl MediaLayout {
    pub fn new(body: Bounds<f32>, scale: f32) -> Self {
        // The console: the cover tile at the body's top-left, the title and
        // artist right of it, and the waveform strip under one gap.
        let console_h = theme::card::MEDIA_CONSOLE_H * scale;
        let cover_size = theme::card::MEDIA_COVER * scale;
        let cover = Bounds::new(body.origin, size(cover_size, cover_size));
        let text_left = cover.origin.x + cover.size.width + theme::SPACE_2 * scale;
        let text_width = (body.origin.x + body.size.width - text_left).max(0.);
        let title = TextLayout::new(text_left, body.origin.y, text_width, theme::TEXT_SM * scale);
        let artist = TextLayout::new(
            text_left,
            title.bounds.origin.y + title.line_height,
            text_width,
            theme::TEXT_XS * scale,
        );
        // The transport row rests on the cover tile's bottom edge; its
        // slots hang left in one stride and the mode slot joins the group
        // after a double gap so the play/pause/next cluster reads as one
        // control and the mode toggle as the next one.
        let btn = theme::card::MEDIA_BTN * scale;
        let transport = Bounds::new(
            point(text_left, cover.origin.y + cover.size.height - btn),
            size(text_width, btn),
        );
        let slot =
            |offset: f32| Bounds::new(transport.origin + point(offset * scale, 0.), size(btn, btn));
        let stride = theme::card::MEDIA_BTN + theme::card::MEDIA_BTN_GAP;
        let prev = slot(0.);
        let play = slot(stride);
        let next = slot(2. * stride);
        let mode = slot(3. * stride + theme::card::MEDIA_BTN_GAP);
        // The clock closes the row: right-aligned text from one gap past the
        // mode slot to the body's inner edge.
        let clock_font = theme::TEXT_XS * scale;
        let clock_left = mode.origin.x + mode.size.width + theme::card::MEDIA_BTN_GAP * scale;
        let clock = TextLayout::new(
            clock_left,
            transport.origin.y + (btn - clock_font - 2.) / 2.,
            (body.origin.x + body.size.width - clock_left).max(0.),
            clock_font,
        );
        // The identity block spans the body from the top down to the
        // transport row; the cover tile covers its left part and the hit
        // test judges the tile first, so the overlap never shows.
        let now_playing = Bounds::new(
            body.origin,
            size(body.size.width, transport.origin.y - body.origin.y),
        );
        let wave = Bounds::new(
            body.origin + point(0., cover_size + theme::SPACE_2 * scale),
            size(body.size.width, theme::card::MEDIA_WAVE_H * scale),
        );
        let row_gap = theme::card::MEDIA_ROW_GAP * scale;
        // The list window hangs one SPACE_2 under the console (the console
        // constant already owns the cover-to-wave gap); the footer keeps
        // the row gap it always had.
        let list_gap = theme::SPACE_2 * scale;
        let list_h = theme::card::MEDIA_LIST_H * scale;
        let list = Bounds::new(
            body.origin + point(0., console_h + list_gap),
            size(body.size.width, list_h),
        );
        let notice = TextLayout::new(
            list.origin.x,
            list.origin.y + (list_h - clock_font - 2.) / 2.,
            list.size.width,
            clock_font,
        );
        let footer = Bounds::new(
            body.origin + point(0., console_h + list_gap + list_h + row_gap),
            size(body.size.width, theme::card::MEDIA_FOOTER_H * scale),
        );
        // Footer children: chip, the two import slots and the clear column,
        // each vertically centered in the footer row.
        let centered = |x: f32, w: f32, h: f32| {
            Bounds::new(
                point(x, footer.origin.y + (footer.size.height - h) / 2.),
                size(w, h),
            )
        };
        let chip_w = theme::card::MEDIA_PLAYLIST_CHIP_W * scale;
        let chip_h = theme::card::MEDIA_CHIP_H * scale;
        let playlist_chip = centered(body.origin.x, chip_w, chip_h);
        let import_files = centered(
            body.origin.x
                + (theme::card::MEDIA_PLAYLIST_CHIP_W + theme::card::MEDIA_BTN_GAP) * scale,
            theme::card::MEDIA_BTN * scale,
            theme::card::MEDIA_BTN * scale,
        );
        let import_folder = centered(
            import_files.origin.x + stride * scale,
            theme::card::MEDIA_BTN * scale,
            theme::card::MEDIA_BTN * scale,
        );
        let clear = centered(
            body.origin.x + body.size.width - theme::card::MEDIA_CLEAR_W * scale,
            theme::card::MEDIA_CLEAR_W * scale,
            chip_h,
        );
        Self {
            cover,
            now_playing,
            title,
            artist,
            transport,
            prev,
            play,
            next,
            mode,
            clock,
            wave,
            list,
            notice,
            footer,
            playlist_chip,
            import_files,
            import_folder,
            clear,
            scale,
        }
    }

    /// Scroll range behind the fixed row window, in unscaled list px — the
    /// unit of the stored offsets, so it is the same at every zoom: whole
    /// rows only, so the window never rests between rows. The peeked
    /// half-row lies outside the range: scrolled to the end, the last row
    /// fills the last whole slot and the strip below it stays empty.
    ///
    /// An associated function, not a method: the range reads nothing off
    /// the layout, and the one place that fits a stored offset to it —
    /// the shell's render-time sync — has no layout at hand.
    pub fn scroll_limit(tracks: usize) -> f32 {
        tracks.saturating_sub(theme::card::MEDIA_ROWS) as f32 * theme::card::MEDIA_ROW_H
    }

    /// One row of the list window. `scroll` arrives unscaled (the stored
    /// wheel offset) and is clamped here against [`Self::scroll_limit`] in
    /// the same units; rows past the window keep their rects — the caller
    /// clips them.
    pub fn row(&self, tracks: usize, index: usize, scroll: f32) -> MediaRowLayout {
        let limit = Self::scroll_limit(tracks);
        let scroll = scroll.clamp(0., limit);
        let h = theme::card::MEDIA_ROW_H * self.scale;
        let bounds = Bounds::new(
            self.list.origin
                + point(
                    0.,
                    (index as f32 * theme::card::MEDIA_ROW_H - scroll) * self.scale,
                ),
            size(self.list.size.width, h),
        );
        let handle_w = theme::card::MEDIA_HANDLE_W * self.scale;
        let remove_w = theme::card::MEDIA_REMOVE_W * self.scale;
        let duration_w = theme::card::MEDIA_DURATION_W * self.scale;
        let font = theme::TEXT_XS * self.scale;
        // Column plan mirrors `ApplicationRowLayout::new`: the handle column,
        // one SPACE_2 of indent, the title taking everything between, then
        // the duration flush before the remove column at the right edge.
        let title_left = bounds.origin.x + handle_w + theme::SPACE_2 * self.scale;
        let duration_left = bounds.origin.x + bounds.size.width - remove_w - duration_w;
        MediaRowLayout {
            bounds,
            handle: Bounds::new(bounds.origin, size(handle_w, h)),
            title: TextLayout::new(
                title_left,
                bounds.origin.y + (h - font - 2.) / 2.,
                duration_left - theme::SPACE_2 * self.scale - title_left,
                font,
            ),
            duration: TextLayout::new(
                duration_left,
                bounds.origin.y + (h - font - 2.) / 2.,
                duration_w,
                font,
            ),
            remove: Bounds::new(
                point(
                    bounds.origin.x + bounds.size.width - remove_w,
                    bounds.origin.y,
                ),
                size(remove_w, h),
            ),
        }
    }

    pub(in crate::ui) fn project(&self, camera: Camera) -> Self {
        Self {
            cover: camera.project_rect(self.cover),
            now_playing: camera.project_rect(self.now_playing),
            title: self.title.project(camera),
            artist: self.artist.project(camera),
            transport: camera.project_rect(self.transport),
            prev: camera.project_rect(self.prev),
            play: camera.project_rect(self.play),
            next: camera.project_rect(self.next),
            mode: camera.project_rect(self.mode),
            clock: self.clock.project(camera),
            wave: camera.project_rect(self.wave),
            list: camera.project_rect(self.list),
            notice: self.notice.project(camera),
            footer: camera.project_rect(self.footer),
            playlist_chip: camera.project_rect(self.playlist_chip),
            import_files: camera.project_rect(self.import_files),
            import_folder: camera.project_rect(self.import_folder),
            clear: camera.project_rect(self.clear),
            scale: camera.zoom,
        }
    }

    pub(in crate::ui) fn translated(mut self, dx: f32, dy: f32) -> Self {
        let shift = |bounds: &mut Bounds<f32>| bounds.origin += point(dx, dy);
        shift(&mut self.cover);
        shift(&mut self.now_playing);
        self.title = self.title.translated(dx, dy);
        self.artist = self.artist.translated(dx, dy);
        shift(&mut self.transport);
        shift(&mut self.prev);
        shift(&mut self.play);
        shift(&mut self.next);
        shift(&mut self.mode);
        self.clock = self.clock.translated(dx, dy);
        shift(&mut self.wave);
        shift(&mut self.list);
        self.notice = self.notice.translated(dx, dy);
        shift(&mut self.footer);
        shift(&mut self.playlist_chip);
        shift(&mut self.import_files);
        shift(&mut self.import_folder);
        shift(&mut self.clear);
        self
    }
}

/// Card geometry shared by the cached and hot paint layers and hit testing.
#[derive(Debug, Clone)]
pub struct NodeLayout {
    pub card: Bounds<f32>,
    pub header: Bounds<f32>,
    pub icon: Bounds<f32>,
    pub title: TextLayout,
    pub badge: Bounds<f32>,
    pub expand: Bounds<f32>,
    pub body: Bounds<f32>,
    pub detail: TextLayout,
    pub meter: Bounds<f32>,
    pub virtual_fader: bool,
    /// The card carries the vertical strip fader at its right edge, next to
    /// the meter tracks: the virtual input (application rows above) and the
    /// media playlist (console above). Orthogonal to `virtual_fader`, which
    /// also means "this card lists applications".
    pub output_fader: bool,
    pub reduction: Option<Bounds<f32>>,
    pub knobs: Vec<KnobLayout>,
    pub chip: Option<ChipLayout>,
    pub recording: Option<RecordingLayout>,
    pub media: Option<MediaLayout>,
    pub matrix: Option<Bounds<f32>>,
    pub curve: Option<Bounds<f32>>,
    /// The spectrum analyzer's plot, laid out like a curve thumbnail: the
    /// body less the vertical meter's strip on the right.
    pub spectrum: Option<Bounds<f32>>,
    pub inputs: Vec<(f32, f32)>,
    pub input_hints: Vec<TextLayout>,
    pub outputs: Vec<(f32, f32)>,
    pub output_hints: Vec<TextLayout>,
    pub scale: f32,
}

pub fn matrix_cell(bounds: Bounds<f32>, scale: f32, output: usize, input: usize) -> Bounds<f32> {
    Bounds {
        origin: bounds.origin
            + point(
                (theme::card::MATRIX_LABEL_W + input as f32 * theme::card::MATRIX_STRIDE) * scale,
                (theme::card::MATRIX_LABEL_H + output as f32 * theme::card::MATRIX_STRIDE) * scale,
            ),
        size: size(
            theme::card::MATRIX_CELL * scale,
            theme::card::MATRIX_CELL * scale,
        ),
    }
}

impl NodeLayout {
    pub fn application_list(&self) -> Bounds<f32> {
        let inset = theme::card::CHIP_BODY_H * self.scale;
        Bounds::new(
            self.body.origin + point(0., inset),
            size(self.body.size.width, self.body.size.height - inset),
        )
    }

    pub fn application_scroll_limit(&self, rows: usize) -> f32 {
        rows.saturating_sub(theme::card::VIRTUAL_INPUT_ROWS) as f32 * theme::card::APPLICATION_ROW_H
    }

    pub fn application_row(&self, rows: usize, index: usize, scroll: f32) -> ApplicationRowLayout {
        let scroll = scroll.clamp(0., self.application_scroll_limit(rows));
        ApplicationRowLayout::new(self.application_list(), self.scale, index, scroll)
    }
    pub(in crate::ui::pages::graph) fn fader_axis(
        &self,
        frame: &super::CanvasFrame,
        dial: Bounds<f32>,
    ) -> super::FaderAxis {
        let dial = frame.window_rect(dial);
        // Both strip-fader cards sweep vertically beside their meter
        // tracks; every other fader runs horizontally along the body.
        if self.virtual_fader || self.output_fader {
            super::FaderAxis::vertical(
                f32::from(dial.top()),
                f32::from(dial.size.height),
                self.scale,
            )
        } else {
            super::FaderAxis::new(
                f32::from(dial.left()),
                f32::from(dial.size.width),
                self.scale,
            )
        }
    }
    pub fn new(node: &CanvasNode) -> Self {
        let width = node.width();
        let body_top = node.y + theme::card::BODY_TOP;
        let height = node.height();
        let port_y = node.y + node.port_offset();
        let padding = theme::card::PADDING;
        let left = node.x + padding;
        let right = node.x + width - padding;
        let virtual_fader = node.vad_playback.is_some();
        // Both strip-fader cards reserve the virtual input's right strip
        // (meter tracks plus the fader rail); every other card keeps the
        // bare meter gutter.
        let output_fader = node
            .knobs
            .first()
            .is_some_and(|knob| knob.control == super::KnobControl::VirtualInputGain);
        let media_fader = output_fader && !virtual_fader;
        let meter_gutter = if output_fader {
            theme::card::VIRTUAL_INPUT_STRIP_W + theme::SPACE_2
        } else {
            theme::card::METER_GUTTER
        };
        let body_width = width
            - 2. * padding
            - meter_gutter
            - if node.gain_reduction {
                theme::card::REDUCTION_GUTTER
            } else {
                0.
            };
        let body = Bounds {
            origin: point(left, body_top),
            size: size(body_width, node.body_height),
        };
        let inputs = (0..node.input_count)
            .map(|index| (node.x, port_y + index as f32 * theme::card::PORT_SPACING))
            .collect::<Vec<_>>();
        let input_hints = (0..node.input_count)
            .map(|index| {
                TextLayout::new(
                    left + theme::card::PORT_HINT_INSET,
                    port_y + index as f32 * theme::card::PORT_SPACING
                        - theme::card::HINT_SIZE / 2.
                        - 1.,
                    theme::card::PORT_HINT_W,
                    theme::card::HINT_SIZE,
                )
            })
            .collect();
        let outputs = (0..node.output_count)
            .map(|index| {
                (
                    node.x + width,
                    port_y + index as f32 * theme::card::PORT_SPACING,
                )
            })
            .collect();
        let output_hints = (0..node.output_count)
            .map(|index| {
                TextLayout::new(
                    right - theme::card::PORT_HINT_INSET - theme::card::PORT_HINT_W,
                    port_y + index as f32 * theme::card::PORT_SPACING
                        - theme::card::HINT_SIZE / 2.
                        - 1.,
                    theme::card::PORT_HINT_W,
                    theme::card::HINT_SIZE,
                )
            })
            .collect();
        let chip_top = body_top + (theme::card::CHIP_BODY_H - theme::card::CHIP_H) / 2.;
        let fader_inset = theme::card::VIRTUAL_INPUT_FADER_GRAB / 2.;
        // The strip's tracks start below the card's top row: the virtual
        // input keeps its binding-chip line clear, the media card leaves
        // that line to the fader's value readout.
        let meter_top = if media_fader {
            body_top + theme::card::MEDIA_STRIP_TOP
        } else {
            body_top + theme::card::CHIP_BODY_H - theme::SPACE_1
        };
        let vertical_dial = Bounds::new(
            point(
                right - theme::card::VIRTUAL_INPUT_FADER_W,
                meter_top - fader_inset,
            ),
            size(
                theme::card::VIRTUAL_INPUT_FADER_W,
                body.bottom() - meter_top + 2. * fader_inset,
            ),
        );
        let meter = if output_fader {
            Bounds::new(
                point(right - theme::card::VIRTUAL_INPUT_STRIP_W, meter_top),
                size(theme::card::METER_SPAN, body.bottom() - meter_top),
            )
        } else {
            Bounds::new(
                point(right - theme::card::METER_SPAN, body_top),
                size(theme::card::METER_SPAN, node.body_height),
            )
        };
        let reduction = node.gain_reduction.then_some(Bounds {
            origin: meter.origin - point(theme::card::REDUCTION_GUTTER, 0.),
            size: size(theme::card::REDUCTION_W, node.body_height),
        });
        let has_fader = node
            .knobs
            .first()
            .is_some_and(|knob| knob.control.horizontal());
        let knob_top = body_top
            + if node.binding.is_some() && !node.opens_details {
                theme::card::CHIP_BODY_H
            } else {
                0.
            }
            + if node.curve.is_some() {
                theme::card::CURVE_BODY_H + 8.
            } else {
                0.
            };
        let knob_cell = body_width / (node.knobs.len() - usize::from(has_fader)).max(1) as f32;
        let knobs = node
            .knobs
            .iter()
            .enumerate()
            .map(|(index, knob)| {
                if knob.control == super::KnobControl::VirtualInputGain {
                    return KnobLayout {
                        dial: vertical_dial,
                        label: TextLayout::new(0., 0., 0., 0.),
                        // The virtual input's readout shares the binding
                        // chip's line; the media card has no chip, so its
                        // readout hugs the body top above the strip.
                        value: TextLayout::new(
                            right - theme::card::VIRTUAL_INPUT_STRIP_W,
                            if media_fader { body_top } else { chip_top },
                            theme::card::VIRTUAL_INPUT_STRIP_W,
                            theme::TEXT_XS,
                        ),
                    };
                }
                if knob.control.horizontal() {
                    return KnobLayout {
                        dial: Bounds {
                            origin: point(left, knob_top + 16.),
                            size: size(body_width, 24.),
                        },
                        label: TextLayout::new(
                            left,
                            knob_top + 1.,
                            body_width / 2.,
                            theme::card::HINT_SIZE,
                        ),
                        value: TextLayout::new(
                            left + body_width / 2.,
                            knob_top,
                            body_width / 2.,
                            11.,
                        ),
                    };
                }
                let dial_x = left + (index - usize::from(has_fader)) as f32 * knob_cell;
                let dial_y = knob_top
                    + if has_fader {
                        theme::card::KNOB_BODY_H
                    } else {
                        0.
                    }
                    + (theme::card::KNOB_BODY_H - theme::card::DIAL_SIZE) / 2.;
                let text_left = dial_x + theme::card::DIAL_SIZE + 8.;
                let text_width = dial_x + knob_cell - 4. - text_left;
                KnobLayout {
                    dial: Bounds {
                        origin: point(dial_x, dial_y),
                        size: size(theme::card::DIAL_SIZE, theme::card::DIAL_SIZE),
                    },
                    label: TextLayout::new(
                        text_left,
                        dial_y + 3.,
                        text_width,
                        theme::card::HINT_SIZE,
                    ),
                    value: TextLayout::new(
                        text_left,
                        dial_y + theme::card::DIAL_SIZE - 14.,
                        text_width,
                        11.,
                    ),
                }
            })
            .collect();
        let chip = node.binding.as_ref().map(|_| {
            let bounds = Bounds {
                origin: point(
                    left,
                    if node.opens_details {
                        body_top + node.body_height - theme::card::CHIP_H - 4.
                    } else {
                        chip_top
                    },
                ),
                size: size(body_width, theme::card::CHIP_H),
            };
            ChipLayout {
                opens_details: node.opens_details,
                icon: Bounds {
                    origin: point(
                        bounds.origin.x + 5.,
                        bounds.origin.y + (theme::card::CHIP_H - theme::card::CHIP_ICON) / 2.,
                    ),
                    size: size(theme::card::CHIP_ICON, theme::card::CHIP_ICON),
                },
                label: TextLayout::new(
                    bounds.origin.x + theme::card::CHIP_ICON + 9.,
                    bounds.origin.y + (theme::card::CHIP_H - 12.) / 2.,
                    bounds.size.width - theme::card::CHIP_ICON - 9. - 18.,
                    11.,
                ),
                chevron: Bounds {
                    origin: point(
                        bounds.origin.x + bounds.size.width - 15.,
                        bounds.origin.y + (theme::card::CHIP_H - 12.) / 2.,
                    ),
                    size: size(12., 12.),
                },
                bounds,
            }
        });
        let body_without_details =
            if node.opens_details && node.body_height > theme::card::CHIP_BODY_H {
                Bounds {
                    size: size(body_width, node.body_height - theme::card::CHIP_BODY_H),
                    ..body
                }
            } else {
                body
            };
        let matrix = node.matrix.as_ref().map(|_| body_without_details);
        let recording = node.recording.as_ref().map(|_| {
            let status_x = 16.;
            let clock_x = 106.;
            let clock_width = body_width - clock_x;
            let remaining_y = body_top + theme::card::REC_ROW_REMAINING;
            // Transport slots sit inset in their bar container, one stride
            // apart; the container is the record slot grown by the same
            // inset on every side, the single geometry the painter uses.
            let slot = |offset: f32| Bounds {
                origin: point(
                    left + theme::card::REC_BAR_INSET + offset,
                    body_top + theme::card::REC_ROW_TRANSPORT + theme::card::REC_BAR_INSET,
                ),
                size: size(theme::card::REC_BTN, theme::card::REC_BTN),
            };
            let record = slot(0.);
            let pause = slot(theme::card::REC_BTN + theme::card::REC_BTN_GAP);
            let stop = slot(2. * (theme::card::REC_BTN + theme::card::REC_BTN_GAP));
            let bar = Bounds {
                origin: point(
                    record.origin.x - theme::card::REC_BAR_INSET,
                    record.origin.y - theme::card::REC_BAR_INSET,
                ),
                size: size(theme::card::REC_TRANSPORT_W, theme::card::REC_TRANSPORT_H),
            };
            RecordingLayout {
                dot: Bounds {
                    origin: point(left, body_top + 4.),
                    size: size(theme::card::REC_DOT, theme::card::REC_DOT),
                },
                status: TextLayout::new(
                    left + status_x,
                    body_top + 2.,
                    clock_x - status_x,
                    theme::card::REC_STATUS_SIZE,
                ),
                duration: TextLayout::new(
                    left + clock_x,
                    body_top,
                    clock_width,
                    theme::card::REC_CLOCK_SIZE,
                ),
                remaining_label: TextLayout::new(
                    left,
                    remaining_y,
                    clock_x,
                    theme::card::REC_REMAINING_SIZE,
                ),
                remaining: TextLayout::new(
                    left + clock_x,
                    remaining_y,
                    clock_width,
                    theme::card::REC_REMAINING_SIZE,
                ),
                bar,
                record,
                pause,
                stop,
            }
        });
        let media = node.media.as_ref().map(|_| MediaLayout::new(body, 1.));
        let curve = node.curve.is_some().then_some(Bounds {
            size: size(
                body.size.width,
                theme::card::CURVE_BODY_H.min(body.size.height),
            ),
            ..body
        });
        let spectrum = node.spectrum.then_some(body_without_details);
        let title_left = left + theme::card::ICON_SIZE + theme::card::HEADER_GAP;
        let expand_left = right - theme::card::BADGE_SIZE;
        let badge_left = expand_left - theme::card::HEADER_GAP - theme::card::BADGE_SIZE;
        Self {
            card: Bounds {
                origin: point(node.x, node.y),
                size: size(width, height),
            },
            header: Bounds {
                origin: point(node.x, node.y),
                size: size(width, theme::card::HEADER_H),
            },
            icon: Bounds {
                origin: point(
                    left,
                    node.y + (theme::card::HEADER_H - theme::card::ICON_SIZE) / 2.,
                ),
                size: size(theme::card::ICON_SIZE, theme::card::ICON_SIZE),
            },
            title: TextLayout::new(
                title_left,
                node.y + (theme::card::HEADER_H - theme::card::TITLE_SIZE - 2.) / 2.,
                badge_left - theme::card::HEADER_GAP - title_left,
                theme::card::TITLE_SIZE,
            ),
            badge: Bounds {
                origin: point(
                    badge_left,
                    node.y + (theme::card::HEADER_H - theme::card::BADGE_SIZE) / 2.,
                ),
                size: size(theme::card::BADGE_SIZE, theme::card::BADGE_SIZE),
            },
            expand: Bounds {
                origin: point(
                    expand_left,
                    node.y + (theme::card::HEADER_H - theme::card::BADGE_SIZE) / 2.,
                ),
                size: size(theme::card::BADGE_SIZE, theme::card::BADGE_SIZE),
            },
            body,
            detail: TextLayout::new(
                left,
                if node.is_bus {
                    port_y - theme::card::HINT_SIZE / 2. - 1.
                } else {
                    body_top + (node.body_height - theme::TEXT_CAPTION - 2.) / 2.
                },
                body_width,
                if node.is_bus {
                    theme::card::HINT_SIZE
                } else {
                    theme::TEXT_CAPTION
                },
            ),
            meter,
            virtual_fader,
            output_fader,
            reduction,
            knobs,
            chip,
            recording,
            media,
            matrix,
            curve,
            spectrum,
            inputs,
            input_hints,
            outputs,
            output_hints,
            scale: 1.,
        }
    }

    pub fn project(&self, camera: Camera) -> Self {
        Self {
            card: camera.project_rect(self.card),
            header: camera.project_rect(self.header),
            icon: camera.project_rect(self.icon),
            title: self.title.project(camera),
            badge: camera.project_rect(self.badge),
            expand: camera.project_rect(self.expand),
            body: camera.project_rect(self.body),
            detail: self.detail.project(camera),
            meter: camera.project_rect(self.meter),
            virtual_fader: self.virtual_fader,
            output_fader: self.output_fader,
            reduction: self.reduction.map(|bounds| camera.project_rect(bounds)),
            knobs: self
                .knobs
                .iter()
                .map(|knob| KnobLayout {
                    dial: camera.project_rect(knob.dial),
                    label: knob.label.project(camera),
                    value: knob.value.project(camera),
                })
                .collect(),
            chip: self.chip.as_ref().map(|chip| ChipLayout {
                opens_details: chip.opens_details,
                bounds: camera.project_rect(chip.bounds),
                icon: camera.project_rect(chip.icon),
                label: chip.label.project(camera),
                chevron: camera.project_rect(chip.chevron),
            }),
            recording: self.recording.as_ref().map(|strip| RecordingLayout {
                dot: camera.project_rect(strip.dot),
                status: strip.status.project(camera),
                duration: strip.duration.project(camera),
                remaining_label: strip.remaining_label.project(camera),
                remaining: strip.remaining.project(camera),
                bar: camera.project_rect(strip.bar),
                record: camera.project_rect(strip.record),
                pause: camera.project_rect(strip.pause),
                stop: camera.project_rect(strip.stop),
            }),
            media: self.media.as_ref().map(|media| media.project(camera)),
            matrix: self.matrix.map(|bounds| camera.project_rect(bounds)),
            curve: self.curve.map(|bounds| camera.project_rect(bounds)),
            spectrum: self.spectrum.map(|bounds| camera.project_rect(bounds)),
            inputs: self
                .inputs
                .iter()
                .map(|anchor| camera.world_to_canvas(*anchor))
                .collect(),
            input_hints: self
                .input_hints
                .iter()
                .map(|hint| hint.project(camera))
                .collect(),
            outputs: self
                .outputs
                .iter()
                .map(|&anchor| camera.world_to_canvas(anchor))
                .collect(),
            output_hints: self
                .output_hints
                .iter()
                .map(|hint| hint.project(camera))
                .collect(),
            scale: camera.zoom,
        }
    }

    /// The projected layout of the same card shifted by a canvas-space
    /// offset — the hot layer's view of a dragged card. Projection is
    /// affine, so this equals [`Self::project`] of the node at its moved
    /// world position; every field is listed explicitly so a layout field
    /// added later cannot silently escape the drag offset.
    pub fn translated(&self, dx: f32, dy: f32) -> Self {
        let shift = |bounds: &mut Bounds<f32>| bounds.origin += point(dx, dy);
        let text = |text: &TextLayout| text.clone().translated(dx, dy);
        let anchor = |anchor: &(f32, f32)| (anchor.0 + dx, anchor.1 + dy);
        Self {
            card: {
                let mut card = self.card;
                shift(&mut card);
                card
            },
            header: self.header + point(dx, dy),
            icon: {
                let mut icon = self.icon;
                shift(&mut icon);
                icon
            },
            title: text(&self.title),
            badge: {
                let mut badge = self.badge;
                shift(&mut badge);
                badge
            },
            expand: {
                let mut expand = self.expand;
                shift(&mut expand);
                expand
            },
            body: {
                let mut body = self.body;
                shift(&mut body);
                body
            },
            detail: text(&self.detail),
            meter: self.meter + point(dx, dy),
            virtual_fader: self.virtual_fader,
            output_fader: self.output_fader,
            reduction: self.reduction.map(|bounds| bounds + point(dx, dy)),
            knobs: self
                .knobs
                .iter()
                .map(|knob| KnobLayout {
                    dial: {
                        let mut dial = knob.dial;
                        shift(&mut dial);
                        dial
                    },
                    label: text(&knob.label),
                    value: text(&knob.value),
                })
                .collect(),
            chip: self.chip.as_ref().map(|chip| ChipLayout {
                opens_details: chip.opens_details,
                bounds: {
                    let mut bounds = chip.bounds;
                    shift(&mut bounds);
                    bounds
                },
                icon: {
                    let mut icon = chip.icon;
                    shift(&mut icon);
                    icon
                },
                label: text(&chip.label),
                chevron: {
                    let mut chevron = chip.chevron;
                    shift(&mut chevron);
                    chevron
                },
            }),
            recording: self.recording.as_ref().map(|strip| RecordingLayout {
                dot: {
                    let mut dot = strip.dot;
                    shift(&mut dot);
                    dot
                },
                status: text(&strip.status),
                duration: text(&strip.duration),
                remaining_label: text(&strip.remaining_label),
                remaining: text(&strip.remaining),
                bar: {
                    let mut bar = strip.bar;
                    shift(&mut bar);
                    bar
                },
                record: {
                    let mut record = strip.record;
                    shift(&mut record);
                    record
                },
                pause: {
                    let mut pause = strip.pause;
                    shift(&mut pause);
                    pause
                },
                stop: {
                    let mut stop = strip.stop;
                    shift(&mut stop);
                    stop
                },
            }),
            media: self.media.clone().map(|media| media.translated(dx, dy)),
            matrix: self.matrix.map(|mut bounds| {
                shift(&mut bounds);
                bounds
            }),
            curve: self.curve.map(|mut bounds| {
                shift(&mut bounds);
                bounds
            }),
            spectrum: self.spectrum.map(|mut bounds| {
                shift(&mut bounds);
                bounds
            }),
            inputs: self.inputs.iter().map(anchor).collect(),
            input_hints: self.input_hints.iter().map(text).collect(),
            outputs: self.outputs.iter().map(anchor).collect(),
            output_hints: self.output_hints.iter().map(text).collect(),
            scale: self.scale,
        }
    }
}
