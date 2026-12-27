//! The media playlist node's inspector section: transport, play mode,
//! playlist management, import, missing files — everything the card's
//! compact window cannot fit — plus the playback buffer row that the
//! builtin-controls dispatch mounts after the section (it is a builtin
//! setting, so it keeps the builtin section's slot in the column).

use std::time::Instant;

use moiren_i18n::t;

use super::*;
use crate::service::{MediaAction, MediaEdit, MediaPhase, PlayMode};
use crate::ui::pages::graph::graph_canvas_view::media_mode_icon;
use crate::ui::pages::graph::media::card::prompt_import;
use crate::ui::presentation::{media_duration_text, media_mode_label, media_phase_text};
use crate::ui::widgets::layout::NoticeBlock;
use moiren_engine::media::MediaSettings;

/// How many missing-file titles the section lists before collapsing the
/// rest into one count.
const MISSING_MAX_ROWS: usize = 8;

/// The buffer-length presets, ascending, spelled in milliseconds.
pub(super) const BUFFER_PRESETS_MS: [u32; 5] = [100, 250, 500, 1_000, 2_000];

/// One preset's length in whole frames at the processing sample rate,
/// rounded to the nearest frame. Every supported processing rate
/// (44.1 kHz and up) keeps even the smallest preset inside the
/// [`MediaSettings`] validity range, so a preset click is always an
/// acceptable builtin state.
pub(crate) fn buffer_preset_frames(millis: u32, sample_rate: u32) -> usize {
    let rate = u64::from(sample_rate).max(1);
    ((u64::from(millis) * rate + 500) / 1_000) as usize
}

/// The stored buffer length spelled in milliseconds: frames x 1000 / rate,
/// rounded to the nearest millisecond.
fn buffer_ms(frames: usize, sample_rate: u32) -> u64 {
    let rate = u64::from(sample_rate).max(1);
    (u64::try_from(frames).unwrap_or(u64::MAX) * 1_000 + rate / 2) / rate
}

fn buffer_preset_label(millis: u32) -> String {
    match millis {
        100 => t!("100 ms").into_owned(),
        250 => t!("250 ms").into_owned(),
        500 => t!("500 ms").into_owned(),
        1_000 => t!("1 s").into_owned(),
        2_000 => t!("2 s").into_owned(),
        other => t!("%{ms} ms", ms = other).into_owned(),
    }
}

/// The play-mode button's test-id slug: the serde (persisted) spelling of
/// the mode, lowercase, so ids read like the saved documents do.
fn mode_slug(mode: PlayMode) -> &'static str {
    match mode {
        PlayMode::Sequential => "sequential",
        PlayMode::SingleLoop => "single_loop",
        PlayMode::ListLoop => "list_loop",
        PlayMode::Shuffle => "shuffle",
    }
}

/// The status dot and word colors for one media phase. Kept local because
/// only the inspector paints this mapping today (the card painter is
/// still pending); if a second surface needs it, the function moves
/// beside `recording_phase_colors` in presentation.rs.
fn media_phase_colors(phase: MediaPhase) -> (Hsla, Hsla) {
    match phase {
        MediaPhase::Stopped => (theme::fg::MUTED, theme::fg::SECONDARY),
        MediaPhase::Playing => (theme::accent::DEFAULT, theme::accent::DEFAULT),
        MediaPhase::Paused => (theme::state::PENDING, theme::state::PENDING),
        MediaPhase::Failed => (theme::status::DANGER, theme::status::DANGER),
    }
}

/// The usable width of the inspector's text column: the fixed 280px panel
/// less its SPACE_4 padding on each side (see `controls::panel`).
fn column_width() -> Pixels {
    px(theme::INSPECTOR_WIDTH - 2. * theme::SPACE_4)
}

/// Whether `text` fits `width` at one text style — the measure-then-attach
/// rule the settings path rows use for their overflow tooltips. The
/// section renders without a `Window`, so the width comes from the app
/// text system's line wrapper (per-character advances, the same measure
/// the inputs' truncation uses) instead of a shaped line.
fn exceeds_width(text: &str, cx: &App, weight: FontWeight, size: f32, width: Pixels) -> bool {
    let mut wrapper = cx.text_system().line_wrapper(
        Font {
            weight,
            ..font(theme::FONT_UI)
        },
        px(size),
    );
    wrapper
        .should_truncate_line(text, width, "\u{2026}", TruncateFrom::End)
        .is_some()
}

fn title_exceeds_column(title: &str, cx: &App) -> bool {
    exceeds_width(
        title,
        cx,
        FontWeight::NORMAL,
        theme::TEXT_SM,
        column_width(),
    )
}

/// The width a playlist row leaves for its name button's label: the column
/// less the row's icon buttons (each as wide as the control is tall, plus
/// the row gap) and the name button's own padding on both sides. The label
/// wears the action button's style.
fn playlist_name_exceeds_row(name: &str, icon_buttons: usize, cx: &App) -> bool {
    let metrics = crate::ui::theme::controls::ControlSize::default().metrics();
    let taken = icon_buttons as f32 * (metrics.height + theme::SPACE_1) + 2. * metrics.padding;
    exceeds_width(
        name,
        cx,
        FontWeight::MEDIUM,
        metrics.font,
        column_width() - px(taken),
    )
}

/// One media section: a hairline rule over its caption, then the section's
/// rows SPACE_1_5 apart. The rule keeps SPACE_3 of air above it — the
/// column's own SPACE_2 gap plus this top padding. Mirrors the recorder's
/// group builder, kept local so that file stays untouched.
fn media_group(id: &'static str, title: &str) -> Div {
    div()
        .flex()
        .flex_col()
        .pt(px(theme::SPACE_1))
        .gap(px(theme::SPACE_1_5))
        .child(
            div()
                .w_full()
                .h(px(theme::HAIRLINE_W))
                .bg(theme::border::HAIRLINE),
        )
        .child(
            div()
                .id(id)
                .gpui_test_observe()
                // The group title reads as `LabelStrong` (audit 03 §3.3:
                // 9 px → 12 / 16 / 700) in the faint color it keeps.
                .text_role(theme::TextRole::LabelStrong)
                .text_color(theme::fg::MUTED)
                .child(title.to_owned()),
        )
}

/// A labeled mono clock row, the recorder's shape with the media clock
/// spelling: whole seconds under "m:ss", unknown as the standard marker.
fn media_clock_row(id: &'static str, title: &str, secs: Option<u64>) -> impl IntoElement {
    div()
        .id(id)
        .gpui_test_observe()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(theme::SPACE_2))
        .child(label(title.to_owned()))
        .child(
            div()
                .text_size(px(theme::TEXT_SM))
                .text_color(if secs.is_some() {
                    theme::fg::PRIMARY
                } else {
                    theme::fg::MUTED
                })
                .font_weight(FontWeight::SEMIBOLD)
                .font_family(theme::FONT_MONO)
                .child(media_duration_text(secs)),
        )
}

/// The failed line's cause, translated at paint time. `MediaSnapshot.error`
/// is a `fault_causes` catalog key (the fault popover's contract: the
/// service stores the stable English key and the UI applies the locale), so
/// it goes through `t!` here instead of reaching the screen as raw English.
fn media_error_text(error: &str) -> String {
    media_error_text_in(error, &rust_i18n::locale())
}

/// [`media_error_text`] under an explicit locale — the locale-pinned seam
/// the paint-translation test uses (the shipped `failure_text_in` precedent),
/// so parallel tests never touch the process-global locale.
pub(crate) fn media_error_text_in(error: &str, locale: &str) -> String {
    t!(error, locale = locale).into_owned()
}

/// The washed danger block under the status row when the node's line is
/// failed; the caller passes the cause already translated at paint time
/// (see [`media_error_text`]), like the fault popover's rows.
fn danger_block(id: &'static str, text: String) -> impl IntoElement {
    div()
        .id(id)
        .gpui_test_observe()
        .child(NoticeBlock::danger().body(text))
}

/// The media section itself: Playback / Play mode / Playlist / Files /
/// Missing files, one group each.
pub(super) fn section(
    shell: &StudioShell,
    snapshot: &crate::service::AppSnapshot,
    entry: &crate::service::GraphNodeState,
    cx: &Context<StudioShell>,
) -> Stateful<Div> {
    let mut root = div()
        .id("media-controls")
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_1_5));
    // The service layer guarantees a media node carries media state; an
    // absent state is a defense against a mid-edit projection, and the
    // empty root keeps the column's spacing intact.
    let Some(media) = entry.media.as_ref() else {
        return root;
    };
    let id = entry.id;
    let this = cx.entity();
    let card = snapshot.graph.media.iter().find(|card| card.node == id);
    let runtime = snapshot.media.iter().find(|entry| entry.node == id);
    let active_empty = media.active().is_none_or(|list| list.tracks.is_empty());

    // --- Playback: phase, current title, failure cause, transport, clocks.
    let phase = card.map_or(MediaPhase::Stopped, |card| card.phase);
    let playing = phase == MediaPhase::Playing;
    let (dot, word) = media_phase_colors(phase);
    // The highlighted track of the active list — the playing track while
    // one sounds, the selection otherwise. A title the 280px column cannot
    // spell hangs its full text as a tooltip (the settings path rows'
    // measure-then-attach rule): the same shape the card's truncated row
    // titles use, so the two surfaces never disagree about when to help.
    let current_title = card
        .and_then(|card| card.current)
        .and_then(|index| media.active().and_then(|list| list.tracks.get(index)))
        .map(|track| track.title.clone());
    // Owned, so the tooltip closure can capture it ('static): the element
    // outlives this render's locals.
    let title_overflow = current_title
        .clone()
        .filter(|title| title_exceeds_column(title, cx));
    let mut playback = media_group("media-group-playback", t!("Playback").as_ref())
        .child(
            div()
                .id("media-status")
                .gpui_test_observe()
                .flex()
                .items_center()
                .gap(px(theme::SPACE_2))
                .child(
                    div()
                        .w(px(theme::card::REC_DOT))
                        .h(px(theme::card::REC_DOT))
                        .rounded_full()
                        .bg(dot),
                )
                .child(
                    div()
                        .text_size(px(theme::TEXT_MD))
                        .text_color(word)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(media_phase_text(phase)),
                ),
        )
        // The highlighted track of the active list — the playing track while
        // one sounds, the selection otherwise. "—" keeps the line's height.
        .child(
            div()
                .id("media-current")
                .gpui_test_observe()
                .text_size(px(theme::TEXT_SM))
                .text_color(theme::fg::SECONDARY)
                .when_some(title_overflow, |line, title| {
                    line.tooltip(move |window, cx| {
                        component::tooltip::Tooltip::new(title.clone()).build(window, cx)
                    })
                })
                .child(current_title.unwrap_or_else(|| "\u{2014}".to_owned())),
        );
    if let Some(error) = runtime.and_then(|entry| entry.error) {
        playback = playback.child(danger_block("media-error", media_error_text(error)));
    }
    let transport = |action: MediaAction| {
        let this = this.clone();
        move |_: &gpui_kit::ClickEvent, _: &mut gpui_kit::Window, cx: &mut gpui_kit::App| {
            this.update(cx, |shell, cx| {
                shell.state.update(cx, |state, _| {
                    state.dispatch(AppRequest::MediaTransport { node: id, action })
                });
            });
        }
    };
    // An empty list has nothing to act on: the buttons stay in place, wear
    // the disabled skin and swallow the press without dispatching.
    let mut row = div()
        .id("media-transport")
        .gpui_test_observe()
        .flex()
        .gap(px(theme::SPACE_2));
    for (key, text, action) in [
        ("media-prev", t!("Previous"), MediaAction::Prev),
        (
            "media-toggle",
            if playing { t!("Pause") } else { t!("Play") },
            MediaAction::Toggle,
        ),
        ("media-next", t!("Next"), MediaAction::Next),
    ] {
        row = row.child(
            div().flex_1().child(
                button(key, text)
                    .variant(ButtonVariant::Secondary)
                    .full_width()
                    .disabled(active_empty)
                    .on_click(transport(action)),
            ),
        );
    }
    let clocks = div()
        .id("media-clocks")
        .gpui_test_observe()
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_1_5))
        .child(media_clock_row(
            "media-position",
            &t!("Position"),
            runtime.map(|entry| u64::from(entry.position_ms / 1_000)),
        ))
        .child(media_clock_row(
            "media-length",
            &t!("Length"),
            runtime.and_then(|entry| entry.duration_ms.map(|ms| u64::from(ms / 1_000))),
        ));
    root = root.child(playback.child(row).child(clocks));

    // --- Play mode: one segmented selector; the active mode carries the
    // primary skin and every option leads with its mode's icon — the card's
    // mode button wears the same four. The labels still wrap two to a line
    // rather than clipping: the 280px column cannot take all four at once.
    let mut mode_row = div()
        .id("media-mode")
        .gpui_test_observe()
        .flex()
        .flex_wrap()
        .gap(px(theme::SPACE_1));
    for mode in [
        PlayMode::Sequential,
        PlayMode::SingleLoop,
        PlayMode::ListLoop,
        PlayMode::Shuffle,
    ] {
        mode_row = mode_row.child(
            div().flex_1().child(
                button(
                    SharedString::from(format!("media-mode-{}", mode_slug(mode))),
                    media_mode_label(mode),
                )
                .variant(ButtonVariant::Ghost)
                .choice(media.mode == mode)
                .icon(media_mode_icon(mode))
                .full_width()
                .on_click(edit(
                    cx.entity(),
                    GraphEdit::EditMedia {
                        node: id,
                        edit: MediaEdit::SetMode(mode),
                    },
                )),
            ),
        );
    }
    root = root.child(media_group("media-group-mode", t!("Play mode").as_ref()).child(mode_row));

    // --- Playlist: one row per list, then the new-list action.
    let mut playlist_group = media_group("media-group-playlist", t!("Playlist").as_ref());
    for (index, list) in media.playlists.iter().enumerate() {
        let mut list_row = div()
            .id(SharedString::from(format!("media-playlist-row-{index}")))
            .gpui_test_observe()
            .flex()
            .items_center()
            .gap(px(theme::SPACE_1));
        list_row = if shell.inspector.read(cx).media_playlist_editing == Some((id, list.id)) {
            // The edited row swaps its name button for the editor; the
            // other rows keep their read-only shape.
            list_row.child(playlist_editor(shell, index, cx))
        } else {
            // A name the row's button cannot spell in full hangs its whole
            // text as a tooltip; the row carries one or two icon buttons.
            let icon_buttons = if media.playlists.len() > 1 { 2 } else { 1 };
            let name_overflow = Some(list.name.clone())
                .filter(|name| playlist_name_exceeds_row(name, icon_buttons, cx));
            list_row
                .child(
                    div().flex_1().child(
                        button(
                            SharedString::from(format!("media-playlist-{index}")),
                            list.name.clone(),
                        )
                        .variant(ButtonVariant::Ghost)
                        .choice(media.active == index)
                        .full_width()
                        .when_some(name_overflow, |button, name| button.tooltip(name))
                        .on_click(edit(
                            cx.entity(),
                            GraphEdit::EditMedia {
                                node: id,
                                edit: MediaEdit::SetActivePlaylist { playlist: index },
                            },
                        )),
                    ),
                )
                .child(
                    button(
                        SharedString::from(format!("media-playlist-rename-{index}")),
                        t!("Rename playlist"),
                    )
                    .icon(ActionIcon::Pencil)
                    .icon_only()
                    .variant(ButtonVariant::Ghost)
                    .on_click({
                        let this = this.clone();
                        move |_, window, cx| {
                            this.update(cx, |shell, cx| {
                                shell.begin_media_playlist_rename(id, index, window, cx);
                                cx.notify();
                            });
                        }
                    }),
                )
        };
        if media.playlists.len() > 1 {
            list_row = list_row.child(
                button(
                    SharedString::from(format!("media-playlist-delete-{index}")),
                    t!("Delete playlist"),
                )
                .icon(ActionIcon::Trash)
                .icon_only()
                .variant(ButtonVariant::Ghost)
                .on_click(edit(
                    cx.entity(),
                    GraphEdit::EditMedia {
                        node: id,
                        edit: MediaEdit::RemovePlaylist { playlist: index },
                    },
                )),
            );
        }
        playlist_group = playlist_group.child(list_row);
    }
    playlist_group = playlist_group.child(
        button("media-playlist-new", t!("New playlist")).on_click(edit(
            cx.entity(),
            GraphEdit::EditMedia {
                node: id,
                edit: MediaEdit::AddPlaylist {
                    name: "Playlist".to_owned(),
                },
            },
        )),
    );
    root = root.child(playlist_group);

    // --- Files: the two import entries share the card's dialog entry
    // point, the clear action edits the active list, and the last import's
    // one-shot summary (its nonzero counts, then its failure cause) closes
    // the group.
    let mut files = media_group("media-group-files", t!("Files").as_ref());
    let mut import_row = div()
        .id("media-import")
        .gpui_test_observe()
        .flex()
        .gap(px(theme::SPACE_2));
    // A dialog is already in flight: prompt_import would refuse the press,
    // so the buttons say so instead of pretending to work.
    let importing = shell.graph_view.media_import_dialog;
    for (key, text, directories) in [
        ("media-import-files", t!("Import files"), false),
        ("media-import-folder", t!("Import folder"), true),
    ] {
        import_row = import_row.child(
            div().flex_1().child(
                button(key, text)
                    .full_width()
                    .disabled(importing)
                    .on_click({
                        let this = this.clone();
                        move |_: &gpui_kit::ClickEvent,
                              _: &mut gpui_kit::Window,
                              cx: &mut gpui_kit::App| {
                            this.update(cx, |shell, cx| {
                                prompt_import(shell, id, directories, cx);
                            });
                        }
                    }),
            ),
        );
    }
    // The clear action is the card's costly two-step one (design 28 R-10):
    // this entry presses the same shared confirmation, keyed by the node and
    // its active list, so an arming on either surface answers on the other.
    // The button wears the confirm face only while that arming still names
    // this node's active, non-empty list.
    let clear_armed = shell.graph_view.media_clear_confirm.is_some_and(|confirm| {
        confirm.node == id
            && !confirm.expired(Instant::now())
            && media
                .active()
                .is_some_and(|list| !list.tracks.is_empty() && list.id == confirm.playlist)
    });
    files = files.child(import_row).child(
        button(
            "media-clear",
            if clear_armed {
                t!("Clear?")
            } else {
                t!("Clear list")
            },
        )
        .variant(if clear_armed {
            ButtonVariant::Danger
        } else {
            ButtonVariant::default()
        })
        .disabled(active_empty)
        .on_click({
            let this = this.clone();
            move |_: &gpui_kit::ClickEvent, _: &mut gpui_kit::Window, cx: &mut gpui_kit::App| {
                this.update(cx, |shell, cx| {
                    crate::ui::pages::graph::media::clear::press(shell, id, cx);
                    cx.notify();
                });
            }
        }),
    );
    if let Some(summary) = snapshot
        .media_import_summary
        .as_ref()
        .filter(|s| s.node == id)
    {
        let mut segments = Vec::new();
        if summary.added > 0 {
            segments.push(t!("Added %{added} tracks", added = summary.added).into_owned());
        }
        if summary.duplicates > 0 {
            segments
                .push(t!("%{duplicates} duplicates", duplicates = summary.duplicates).into_owned());
        }
        if summary.overflow > 0 {
            segments.push(t!("%{overflow} overflow", overflow = summary.overflow).into_owned());
        }
        if summary.skipped_unreadable > 0 {
            segments.push(
                t!(
                    "%{unreadable} unreadable",
                    unreadable = summary.skipped_unreadable
                )
                .into_owned(),
            );
        }
        if summary.skipped_unsupported > 0 {
            segments.push(
                t!(
                    "%{unsupported} unsupported",
                    unsupported = summary.skipped_unsupported
                )
                .into_owned(),
            );
        }
        if !segments.is_empty() {
            files = files.child(
                div()
                    .id("media-summary")
                    .gpui_test_observe()
                    .text_size(px(theme::TEXT_SM))
                    .text_color(theme::fg::SECONDARY)
                    .child(segments.join(" · ")),
            );
        }
        if let Some(cause) = summary.cause {
            files = files.child(
                div()
                    .id("media-summary-cause")
                    .gpui_test_observe()
                    .text_size(px(theme::TEXT_SM))
                    .text_color(theme::status::DANGER)
                    .child(t!(cause).to_owned()),
            );
        }
    }
    root = root.child(files);

    // --- Missing files: the observed gaps between the active list and the
    // disk, collapsed after eight titles.
    if let Some(card) = card.filter(|card| !card.missing.is_empty()) {
        let shown = card.missing.len().min(MISSING_MAX_ROWS);
        let mut missing = media_group("media-group-missing", t!("Missing files").as_ref());
        for index in &card.missing[..shown] {
            let title = media
                .active()
                .and_then(|list| list.tracks.get(*index))
                .map_or_else(|| "\u{2014}".to_owned(), |track| track.title.clone());
            missing = missing.child(
                div()
                    .id(SharedString::from(format!("media-missing-{index}")))
                    .gpui_test_observe()
                    .text_size(px(theme::TEXT_SM))
                    .text_color(theme::status::DANGER)
                    .child(title),
            );
        }
        if card.missing.len() > shown {
            missing = missing.child(
                div()
                    .id("media-missing-more")
                    .gpui_test_observe()
                    .text_size(px(theme::TEXT_SM))
                    .text_color(theme::status::DANGER)
                    .child(
                        t!("And %{count} more", count = card.missing.len() - shown).into_owned(),
                    ),
            );
        }
        root = root.child(missing);
    }

    root
}

/// One playlist row's inline rename editor: the input plus the confirm and
/// cancel buttons, with the length hint under the input while the last
/// commit attempt failed the name check. Escape lands on the row's key
/// listener — the input itself lets the keystroke propagate — and the
/// canvas never sees it because the row is outside the canvas's focus path.
fn playlist_editor(shell: &StudioShell, index: usize, cx: &Context<StudioShell>) -> Div {
    let cell = div()
        .flex_1()
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_1))
        .child(
            div()
                .id(SharedString::from(format!("media-playlist-editor-{index}")))
                .gpui_test_observe()
                .flex()
                .items_center()
                .gap(px(theme::SPACE_1))
                .on_key_down({
                    let this = cx.entity();
                    move |event, _, cx| {
                        if event.keystroke.key.as_str() == "escape" {
                            this.update(cx, |shell, cx| shell.cancel_media_playlist_rename(cx));
                            cx.stop_propagation();
                        }
                    }
                })
                .child(
                    div().flex_1().child(
                        crate::ui::widgets::text_input(
                            &shell.inspector.read(cx).media_playlist_name,
                        )
                        .id("media-playlist-name-input"),
                    ),
                )
                .child(
                    button(
                        SharedString::from(format!("media-playlist-rename-confirm-{index}")),
                        t!("Confirm rename"),
                    )
                    .icon(ActionIcon::Check)
                    .icon_only()
                    .on_click({
                        let this = cx.entity();
                        move |_, _, cx| {
                            this.update(cx, |shell, cx| shell.confirm_media_playlist_rename(cx));
                        }
                    }),
                )
                .child(
                    button(
                        SharedString::from(format!("media-playlist-rename-cancel-{index}")),
                        t!("Cancel rename"),
                    )
                    .icon(ActionIcon::Cancel)
                    .icon_only()
                    .on_click({
                        let this = cx.entity();
                        move |_, _, cx| {
                            this.update(cx, |shell, cx| shell.cancel_media_playlist_rename(cx));
                        }
                    }),
                ),
        );
    if shell.inspector.read(cx).media_playlist_name_invalid {
        return cell.child(
            div()
                .id("media-playlist-rename-error")
                .gpui_test_observe()
                .text_size(px(theme::TEXT_SM))
                .text_color(theme::status::DANGER)
                .child(t!("Use 1 to 64 characters").to_owned()),
        );
    }
    cell
}

/// The playback buffer group: the stored length plus the preset row. Called
/// from the `MediaPlaylist` arm of `builtin_controls`, because the buffer is
/// a builtin setting and keeps that section's slot in the column.
pub(super) fn buffer_row(
    view: Stateful<Div>,
    id: moiren_core::graph::NodeId,
    settings: &MediaSettings,
    snapshot: &crate::service::AppSnapshot,
    cx: &Context<StudioShell>,
) -> Stateful<Div> {
    let rate = snapshot.audio_settings.processing.sample_rate;
    let buffer =
        media_group("media-group-buffer", t!("Playback buffer").as_ref()).child(detail_mono(
            &t!("Current"),
            t!("%{ms} ms", ms = buffer_ms(settings.buffer_frames, rate)).into_owned(),
        ));
    let mut row = div()
        .id("media-buffer")
        .gpui_test_observe()
        .flex()
        .flex_wrap()
        .gap(px(theme::SPACE_1));
    for millis in BUFFER_PRESETS_MS {
        let frames = buffer_preset_frames(millis, rate);
        row = row.child(
            div().flex_1().child(
                button(
                    SharedString::from(format!("media-buffer-{millis}")),
                    buffer_preset_label(millis),
                )
                // A preset is lit only while the stored frame count is exactly
                // this preset's frame count; an off-grid stored value leaves
                // every preset unlit rather than mislabeling one as active.
                .variant(ButtonVariant::Ghost)
                .choice(frames == settings.buffer_frames)
                .full_width()
                .on_click(edit(
                    cx.entity(),
                    GraphEdit::SetBuiltin {
                        node: id,
                        state: crate::service::BuiltinState::MediaPlaylist(MediaSettings {
                            buffer_frames: frames,
                        }),
                    },
                )),
            ),
        );
    }
    view.child(buffer.child(row))
}

impl StudioShell {
    /// Enters the inline rename for one playlist row, seeded with the name
    /// it shows today and focused so typing replaces it immediately. The
    /// same shape as the node rename's `begin_node_rename`. The edit
    /// remembers the playlist's id, not its row: rows shift when another
    /// list goes away mid-edit.
    fn begin_media_playlist_rename(
        &mut self,
        node: moiren_core::graph::NodeId,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let list = {
            let state = self.state.read(cx);
            state
                .snapshot
                .graph
                .node(node)
                .and_then(|entry| entry.media.as_ref())
                .and_then(|media| media.playlists.get(index))
                .map(|list| (list.id, list.name.clone()))
        };
        let Some((playlist, initial)) = list else {
            return;
        };
        let input = self.inspector.update(cx, |inspector, _| {
            inspector.media_playlist_editing = Some((node, playlist));
            inspector.media_playlist_name_invalid = false;
            inspector.media_playlist_name.clone()
        });
        input.update(cx, |input, cx| input.set_value(initial, window, cx));
        let handle = input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    }

    /// Commits the inline playlist rename: Enter, ✓ and focus loss land
    /// here. An empty value cancels; the unchanged value closes without a
    /// request; a value failing the service-side check keeps the editor
    /// open with the hint; everything else dispatches `RenamePlaylist` and
    /// closes the editor.
    pub(crate) fn confirm_media_playlist_rename(&mut self, cx: &mut Context<Self>) {
        let (editing, input) = {
            let inspector = self.inspector.read(cx);
            (
                inspector.media_playlist_editing,
                inspector.media_playlist_name.clone(),
            )
        };
        let Some((node, playlist)) = editing else {
            return;
        };
        let name = input.read(cx).value().trim().to_string();
        // The edited list's row today: found by id, because another list
        // may have come or gone since the edit began.
        let stored = {
            let state = self.state.read(cx);
            state
                .snapshot
                .graph
                .node(node)
                .and_then(|entry| entry.media.as_ref())
                .and_then(|media| {
                    media
                        .playlists
                        .iter()
                        .position(|list| list.id == playlist)
                        .map(|index| (index, media.playlists[index].name.clone()))
                })
        };
        let Some((index, stored)) = stored else {
            // The list itself vanished mid-edit (removed, node deleted,
            // selection moved): close instead of committing into a row
            // that is no longer this one; the per-render sync would do the
            // same next frame.
            self.cancel_media_playlist_rename(cx);
            return;
        };
        if name.is_empty() || name == stored {
            self.cancel_media_playlist_rename(cx);
            return;
        }
        let valid =
            !name.contains('\0') && name.chars().count() <= crate::service::MAX_PLAYLIST_NAME;
        if !valid {
            // Keep the editor (and the typed value) so the user can trim
            // the name instead of retyping it from scratch.
            self.inspector.update(cx, |inspector, _| {
                inspector.media_playlist_name_invalid = true;
            });
            cx.notify();
            return;
        }
        self.inspector.update(cx, |inspector, _| {
            inspector.media_playlist_editing = None;
            inspector.media_playlist_name_invalid = false;
        });
        self.state.update(cx, |state, _| {
            state.dispatch(AppRequest::EditGraph(GraphEdit::EditMedia {
                node,
                edit: MediaEdit::RenamePlaylist {
                    playlist: index,
                    name,
                },
            }))
        });
        cx.notify();
    }

    /// Discards the inline playlist rename without touching the stored
    /// names. Explicit cancel is the ✗ button and the row's Escape.
    fn cancel_media_playlist_rename(&mut self, cx: &mut Context<Self>) {
        let cleared = self.inspector.update(cx, |inspector, _| {
            if inspector.media_playlist_editing.take().is_some() {
                inspector.media_playlist_name_invalid = false;
                true
            } else {
                false
            }
        });
        if cleared {
            cx.notify();
        }
    }

    /// Per-render housekeeping for the playlist rename, mirroring
    /// `sync_node_name`: the edit names its list by id, so the list itself
    /// going away — or the selection moving off the node — must end the
    /// edit before the next commit.
    pub(crate) fn sync_media_playlist_edit(&mut self, cx: &mut Context<Self>) {
        let Some((node, playlist)) = self.inspector.read(cx).media_playlist_editing else {
            return;
        };
        let still_editable = self.selection.node == Some(node)
            && self
                .state
                .read(cx)
                .snapshot
                .graph
                .node(node)
                .and_then(|entry| entry.media.as_ref())
                .is_some_and(|media| media.playlists.iter().any(|list| list.id == playlist));
        if !still_editable {
            self.inspector.update(cx, |inspector, _| {
                inspector.media_playlist_editing = None;
                inspector.media_playlist_name_invalid = false;
            });
        }
    }
}
