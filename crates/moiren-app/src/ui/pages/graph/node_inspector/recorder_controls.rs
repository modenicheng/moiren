//! The recorder inspector shares the card's phase and available transport actions.
use moiren_i18n::t;

use super::*;
use crate::service::{AppRequest, RecordingFormat};
use crate::ui::ButtonVariant;
use crate::ui::pages::graph::graph_canvas::RecordAction;
use crate::ui::presentation::{recording_clock_text, recording_phase_colors, recording_phase_text};
use moiren_engine::recorder::RecorderSettings;

fn recorder_step_row(
    key: &'static str,
    label_text: impl Into<SharedString>,
    value: String,
    down: ActionButton,
    up: ActionButton,
) -> Stateful<Div> {
    div()
        .id(key)
        .flex()
        .items_center()
        .justify_between()
        .gap(px(theme::SPACE_1_5))
        .child(label(label_text))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(theme::SPACE_1))
                .child(down)
                .child(detail("", value))
                .child(up),
        )
}

/// FLAC encoding knobs: one compression level walking the 0 (fastest)
/// through 8 (best) presets. Preference-level setting applied to the next
/// start, never to a running session.
fn recorder_flac_controls(shell: &StudioShell, this: &Entity<StudioShell>) -> Stateful<Div> {
    use moiren_engine::recorder::{FLAC_MAX_LEVEL, FlacEncoding};

    let flac = shell.recording_flac();
    let persist = |next: FlacEncoding| {
        let this = this.clone();
        move |_: &gpui_kit::ClickEvent, _: &mut gpui_kit::Window, cx: &mut gpui_kit::App| {
            this.update(cx, |shell, cx| {
                shell.preferences.values.recording_flac = next;
                shell.save_preferences_quiet(cx);
                cx.notify();
            });
        }
    };
    div()
        .id("recorder-flac")
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_1_5))
        .child(recorder_step_row(
            "recorder-flac-level",
            t!("Compression level"),
            t!(
                "%{level} of %{max}",
                level = flac.level,
                max = FLAC_MAX_LEVEL
            )
            .to_string(),
            button("recorder-flac-level-down", "\u{2212}")
                .disabled(flac.level == 0)
                .on_click(persist(FlacEncoding {
                    level: flac.level.saturating_sub(1),
                })),
            button("recorder-flac-level-up", "+")
                .disabled(flac.level == FLAC_MAX_LEVEL)
                .on_click(persist(FlacEncoding {
                    level: (flac.level + 1).min(FLAC_MAX_LEVEL),
                })),
        ))
        .child(
            div()
                .id("recorder-flac-level-hint")
                .text_size(px(theme::TEXT_SM))
                .text_color(theme::TEXT_MUTED)
                .child(t!("0 is fastest, 8 is smallest.").to_owned()),
        )
}

/// MP3 encoding knobs: the rate-control mode as one segmented selector, then
/// the matching bitrate ladder or VBR quality stepper. Preference-level
/// settings applied to the next start, never to a running session.
fn recorder_mp3_controls(shell: &StudioShell, this: &Entity<StudioShell>) -> Stateful<Div> {
    use moiren_engine::recorder::{MP3_BITRATE_KBPS, Mp3Encoding, Mp3Mode};

    let mp3 = shell.recording_mp3();
    let persist = |next: Mp3Encoding| {
        let this = this.clone();
        move |_: &gpui_kit::ClickEvent, _: &mut gpui_kit::Window, cx: &mut gpui_kit::App| {
            this.update(cx, |shell, cx| {
                shell.preferences.values.recording_mp3 = next;
                shell.save_preferences_quiet(cx);
                cx.notify();
            });
        }
    };
    let quality = match mp3.mode {
        Mp3Mode::Vbr { quality } => quality,
        Mp3Mode::Cbr => 2,
    };
    let mut section = div()
        .id("recorder-mp3")
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_1_5));
    let mut mode_row = div().id("recorder-mp3-mode").flex().gap(px(theme::SPACE_1));
    mode_row = mode_row.child(
        div().flex_1().child(
            button("recorder-mp3-cbr", t!("CBR"))
                .variant(if matches!(mp3.mode, Mp3Mode::Cbr) {
                    ButtonVariant::Primary
                } else {
                    ButtonVariant::Secondary
                })
                .full_width()
                .on_click(persist(Mp3Encoding {
                    mode: Mp3Mode::Cbr,
                    ..mp3
                })),
        ),
    );
    mode_row = mode_row.child(
        div().flex_1().child(
            button("recorder-mp3-vbr", t!("VBR"))
                .variant(if matches!(mp3.mode, Mp3Mode::Vbr { .. }) {
                    ButtonVariant::Primary
                } else {
                    ButtonVariant::Secondary
                })
                .full_width()
                .on_click(persist(Mp3Encoding {
                    mode: Mp3Mode::Vbr { quality },
                    ..mp3
                })),
        ),
    );
    section = section.child(mode_row);
    match mp3.mode {
        Mp3Mode::Cbr => {
            let index = MP3_BITRATE_KBPS
                .iter()
                .position(|&kbps| kbps == mp3.bitrate_kbps)
                .unwrap_or_default();
            let top = MP3_BITRATE_KBPS.len() - 1;
            section = section.child(recorder_step_row(
                "recorder-mp3-bitrate",
                t!("Bitrate"),
                t!("%{kbps} kbps", kbps = mp3.bitrate_kbps).to_string(),
                button("recorder-mp3-bitrate-down", "\u{2212}")
                    .disabled(index == 0)
                    .on_click(persist(Mp3Encoding {
                        bitrate_kbps: MP3_BITRATE_KBPS[index.saturating_sub(1)],
                        ..mp3
                    })),
                button("recorder-mp3-bitrate-up", "+")
                    .disabled(index == top)
                    .on_click(persist(Mp3Encoding {
                        bitrate_kbps: MP3_BITRATE_KBPS[(index + 1).min(top)],
                        ..mp3
                    })),
            ));
        }
        Mp3Mode::Vbr { quality } => {
            section = section.child(recorder_step_row(
                "recorder-mp3-quality",
                t!("VBR quality"),
                quality.to_string(),
                button("recorder-mp3-quality-down", "\u{2212}")
                    .disabled(quality == 0)
                    .on_click(persist(Mp3Encoding {
                        mode: Mp3Mode::Vbr {
                            quality: quality.saturating_sub(1),
                        },
                        ..mp3
                    })),
                button("recorder-mp3-quality-up", "+")
                    .disabled(quality == 9)
                    .on_click(persist(Mp3Encoding {
                        mode: Mp3Mode::Vbr {
                            quality: (quality + 1).min(9),
                        },
                        ..mp3
                    })),
            ));
            section = section.child(
                div()
                    .id("recorder-mp3-quality-hint")
                    .text_size(px(theme::TEXT_SM))
                    .text_color(theme::TEXT_MUTED)
                    .child(t!("0 is best.").to_owned()),
            );
        }
    }
    section
}

/// One recorder section: a hairline rule over its uppercase caption, then
/// the section's rows SPACE_1_5 apart. The rule keeps SPACE_3
/// of air above it — the column's own SPACE_2 gap plus this top padding.
fn recorder_group(id: &'static str, title: &str) -> Div {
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

/// The failed session's diagnostic: the raw engine error never
/// localizes, like the catalog error string, so the wash container carries
/// the danger styling the bare text used to lack.
fn recorder_error_block(error: &str) -> impl IntoElement {
    div()
        .id("recorder-error")
        .gpui_test_observe()
        .rounded(px(theme::RADIUS_SM))
        .bg(theme::DANGER_WASH)
        .p(px(theme::SPACE_2))
        .text_size(px(theme::TEXT_SM))
        .text_color(theme::DANGER)
        .child(error.to_owned())
}

fn clock_row(id: &'static str, title: &str, secs: Option<u64>) -> impl IntoElement {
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
                .child(recording_clock_text(secs)),
        )
}

pub(super) fn controls(
    mut view: Stateful<Div>,
    node: &moiren_core::graph::Node,
    settings: &RecorderSettings,
    snapshot: &crate::service::AppSnapshot,
    shell: &StudioShell,
    cx: &Context<StudioShell>,
) -> Stateful<Div> {
    let id = node.id();
    let session = snapshot.recordings.iter().find(|entry| entry.node == id);
    let live = session.is_some_and(|entry| !entry.phase.is_terminal());
    let phase = session.map(|entry| entry.phase);
    let sample_rate = snapshot.audio_settings.processing.sample_rate as usize;
    let this = cx.entity();
    let (dot, word) = recording_phase_colors(phase);
    view = view.child(
        div()
            .id("recorder-status")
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
                    .child(recording_phase_text(phase)),
            ),
    );
    if let Some(error) = session.and_then(|entry| entry.error.as_ref()) {
        view = view.child(recorder_error_block(error.as_str()));
    }
    // Transport mirror, up front after the status: the quick actions sit
    // before the sections so start/pause/stop are one glance away. The icons
    // put the transport's vocabulary where the eye already looks for it; the
    // destructive stop wears the danger skin.
    let transport = |request: AppRequest| {
        let this = this.clone();
        move |_: &gpui_kit::ClickEvent, _: &mut gpui_kit::Window, cx: &mut gpui_kit::App| {
            this.update(cx, |shell, cx| {
                shell
                    .state
                    .update(cx, |state, _| state.dispatch(request.clone()));
            });
        }
    };
    let mut row = div()
        .id("recorder-transport")
        .gpui_test_observe()
        .flex()
        .gap(px(theme::SPACE_2));
    for action in [
        RecordAction::Record,
        RecordAction::Pause,
        RecordAction::Stop,
    ]
    .into_iter()
    .filter_map(|slot| slot.available(phase))
    {
        let (key, text, icon, variant, request) = match action {
            RecordAction::Record => (
                "recorder-start",
                t!("Record"),
                ActionIcon::Record,
                ButtonVariant::Primary,
                AppRequest::StartRecording {
                    node: id,
                    directory: shell.recording_output_directory(),
                    format: shell.recording_format(),
                    mp3: shell.recording_mp3(),
                    flac: shell.recording_flac(),
                },
            ),
            RecordAction::Pause => (
                "recorder-pause",
                t!("Pause"),
                ActionIcon::Pause,
                ButtonVariant::Secondary,
                AppRequest::PauseRecording { node: id },
            ),
            RecordAction::Resume => (
                "recorder-resume",
                t!("Resume"),
                ActionIcon::Play,
                ButtonVariant::Primary,
                AppRequest::ResumeRecording { node: id },
            ),
            RecordAction::Stop => (
                "recorder-stop",
                t!("Stop"),
                ActionIcon::Stop,
                ButtonVariant::Danger,
                AppRequest::StopRecording { node: id },
            ),
        };
        row = row.child(
            div().flex_1().child(
                button(key, text)
                    .variant(variant)
                    .icon(icon)
                    .full_width()
                    .on_click(transport(request)),
            ),
        );
    }
    view = view.child(row);

    let mut session_group = div()
        .id("recorder-group-session")
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_1_5))
        .child(clock_row(
            "recorder-elapsed",
            &t!("Elapsed"),
            session.and_then(|entry| entry.elapsed_secs()),
        ))
        .child(clock_row(
            "recorder-remaining",
            &t!("Est. left"),
            shell.remaining_recording_secs(snapshot, session, node.channels()),
        ));
    if let Some(entry) = session.filter(|entry| entry.dropped_frames > 0) {
        session_group = session_group.child(detail(
            &t!("Dropped frames"),
            entry.dropped_frames.to_string(),
        ));
    }
    view = view.child(session_group.gpui_test_observe());
    let mut output = recorder_group("recorder-group-output", t!("OUTPUT").as_ref()).child(
        button("recorder-directory", t!("Change directory…")).on_click({
            let this = this.clone();
            move |_, _, cx| {
                this.update(cx, |shell, cx| shell.change_recording_directory(cx));
            }
        }),
    );
    // Format: one segmented selector; the selected option carries the
    // primary skin, and the encoding knobs mount beneath it.
    let format = shell.recording_format();
    let mut format_row = div().id("recorder-format").flex().gap(px(theme::SPACE_1));
    for (key, selected, next_format) in [
        (
            "recorder-format-wav",
            format == RecordingFormat::Wav,
            RecordingFormat::Wav,
        ),
        (
            "recorder-format-mp3",
            format == RecordingFormat::Mp3,
            RecordingFormat::Mp3,
        ),
        (
            "recorder-format-flac",
            format == RecordingFormat::Flac,
            RecordingFormat::Flac,
        ),
    ] {
        let label = match next_format {
            RecordingFormat::Wav => t!("WAV"),
            RecordingFormat::Mp3 => t!("MP3"),
            RecordingFormat::Flac => t!("FLAC"),
        };
        let this = this.clone();
        format_row = format_row.child(
            div().flex_1().child(
                button(key, label)
                    .variant(if selected {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Secondary
                    })
                    .full_width()
                    .on_click(
                        move |_: &gpui_kit::ClickEvent,
                              _: &mut gpui_kit::Window,
                              cx: &mut gpui_kit::App| {
                            this.update(cx, |shell, cx| {
                                shell.preferences.values.recording_format = next_format;
                                shell.save_preferences_quiet(cx);
                                cx.notify();
                            });
                        },
                    ),
            ),
        );
    }
    output = output.child(format_row);
    // Encoding knobs apply to the next encoded start, like the format itself.
    if format == RecordingFormat::Mp3 {
        output = output.child(recorder_mp3_controls(shell, &this));
    }
    if format == RecordingFormat::Flac {
        output = output.child(recorder_flac_controls(shell, &this));
    }
    if format != RecordingFormat::Wav {
        // One apply hint closes the format group: the format and the knobs
        // above are preference-level settings, never mid-session changes.
        output = output.child(
            div()
                .id(if format == RecordingFormat::Mp3 {
                    "recorder-mp3-apply-hint"
                } else {
                    "recorder-flac-apply-hint"
                })
                .text_size(px(theme::TEXT_SM))
                .text_color(theme::TEXT_MUTED)
                .child(t!("Applies to the next recording.").to_owned()),
        );
    }
    view = view.child(output);
    // One-second steps use the processing rate. Changing the buffer would
    // revoke the live session, so the buttons lock while one runs.
    let second = sample_rate.max(1);
    let mut buffer = recorder_group("recorder-group-buffer", t!("BUFFER").as_ref())
        .child(label(crate::ui::presentation::buffer_text(
            settings.capacity_frames as u32,
            sample_rate as u32,
        )))
        .child(
            div()
                .id("recorder-buffer")
                .flex()
                .gap(px(theme::SPACE_1_5))
                .child(
                    button("recorder-shrink", "\u{2212}")
                        .disabled(live)
                        .on_click(edit(
                            cx.entity(),
                            GraphEdit::SetBuiltin {
                                node: id,
                                state: crate::service::BuiltinState::Recorder(RecorderSettings {
                                    capacity_frames: settings
                                        .capacity_frames
                                        .saturating_sub(second)
                                        .max(1),
                                }),
                            },
                        )),
                )
                .child(
                    button("recorder-expand", "+").disabled(live).on_click(edit(
                        cx.entity(),
                        GraphEdit::SetBuiltin {
                            node: id,
                            state: crate::service::BuiltinState::Recorder(RecorderSettings {
                                capacity_frames: settings
                                    .capacity_frames
                                    .saturating_add(second)
                                    .min(RecorderSettings::MAX_CAPACITY_FRAMES),
                            }),
                        },
                    )),
                ),
        );
    if live {
        buffer = buffer.child(label(t!("The buffer is fixed while a recording runs.")));
    }
    view = view.child(buffer);
    view
}
