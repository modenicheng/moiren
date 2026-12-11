//! The media playlist node's inspector section: transport, play mode,
//! playlist management, import, missing files — everything the card's
//! compact window cannot fit — plus the playback buffer row that the
//! builtin-controls dispatch mounts after the section (it is a builtin
//! setting, so it keeps the builtin section's slot in the column).

use rust_i18n::t;

use super::*;
use crate::service::{MediaAction, MediaEdit, MediaPhase, PlayMode};
use crate::ui::pages::graph::media_card::prompt_import;
use crate::ui::presentation::{media_duration_text, media_mode_label, media_phase_text};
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
        MediaPhase::Stopped => (theme::TEXT_FAINT, theme::TEXT_MUTED),
        MediaPhase::Playing => (theme::controls::PRIMARY, theme::controls::PRIMARY),
        MediaPhase::Paused => (theme::WARNING, theme::WARNING),
        MediaPhase::Failed => (theme::DANGER, theme::DANGER),
    }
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
        .child(div().w_full().h(px(theme::HAIRLINE_W)).bg(theme::HAIRLINE))
        .child(
            div()
                .id(id)
                .gpui_test_observe()
                .text_size(px(theme::TEXT_TINY))
                .text_color(theme::TEXT_FAINT)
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
                    theme::TEXT
                } else {
                    theme::TEXT_FAINT
                })
                .font_weight(FontWeight::SEMIBOLD)
                .font_family(theme::FONT_MONO)
                .child(media_duration_text(secs)),
        )
}

/// The washed danger block under the status row when the node's line is
/// failed; the text is a fault-catalog key translated at draw time.
fn danger_block(id: &'static str, text: &str) -> impl IntoElement {
    div()
        .id(id)
        .gpui_test_observe()
        .rounded(px(theme::RADIUS_SM))
        .bg(theme::DANGER_WASH)
        .p(px(theme::SPACE_2))
        .text_size(px(theme::TEXT_SM))
        .text_color(theme::DANGER)
        .child(text.to_owned())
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
                .text_color(theme::TEXT_MUTED)
                .child(
                    card.and_then(|card| card.current)
                        .and_then(|index| media.active().and_then(|list| list.tracks.get(index)))
                        .map_or_else(|| "\u{2014}".to_owned(), |track| track.title.clone()),
                ),
        );
    if let Some(error) = runtime.and_then(|entry| entry.error.as_ref()) {
        playback = playback.child(danger_block("media-error", error));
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
    // primary skin. The four spelled-out labels overflow the 280px column
    // on one line, so the row wraps (the spectrum FFT row's precedent)
    // instead of clipping its tail buttons.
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
                .variant(if media.mode == mode {
                    ButtonVariant::Primary
                } else {
                    ButtonVariant::Ghost
                })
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
        list_row = list_row.child(
            div().flex_1().child(
                button(
                    SharedString::from(format!("media-playlist-{index}")),
                    list.name.clone(),
                )
                .variant(if media.active == index {
                    ButtonVariant::Primary
                } else {
                    ButtonVariant::Ghost
                })
                .full_width()
                .on_click(edit(
                    cx.entity(),
                    GraphEdit::EditMedia {
                        node: id,
                        edit: MediaEdit::SetActivePlaylist { playlist: index },
                    },
                )),
            ),
        );
        // The rename button (a later task) slots into this row's trailing
        // seat, between the name and the delete control.
        if media.playlists.len() > 1 {
            list_row = list_row.child(
                button(
                    SharedString::from(format!("media-playlist-delete-{index}")),
                    t!("Delete playlist"),
                )
                .icon(ActionIcon::Trash)
                .icon_only()
                .tooltip(t!("Delete playlist"))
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
    files = files.child(import_row).child(
        button("media-clear", t!("Clear list"))
            .disabled(active_empty)
            .on_click(edit(
                cx.entity(),
                GraphEdit::EditMedia {
                    node: id,
                    edit: MediaEdit::Clear {
                        playlist: media.active,
                    },
                },
            )),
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
                    .text_color(theme::TEXT_MUTED)
                    .child(segments.join(" · ")),
            );
        }
        if let Some(cause) = summary.cause {
            files = files.child(
                div()
                    .id("media-summary-cause")
                    .gpui_test_observe()
                    .text_size(px(theme::TEXT_SM))
                    .text_color(theme::DANGER)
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
                    .text_color(theme::DANGER)
                    .child(title),
            );
        }
        if card.missing.len() > shown {
            missing = missing.child(
                div()
                    .id("media-missing-more")
                    .gpui_test_observe()
                    .text_size(px(theme::TEXT_SM))
                    .text_color(theme::DANGER)
                    .child(
                        t!("And %{count} more", count = card.missing.len() - shown).into_owned(),
                    ),
            );
        }
        root = root.child(missing);
    }

    root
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
                .variant(if frames == settings.buffer_frames {
                    ButtonVariant::Primary
                } else {
                    ButtonVariant::Ghost
                })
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
