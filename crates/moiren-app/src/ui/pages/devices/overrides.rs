use super::*;
use crate::service::AudioSettings;
use crate::ui::shell::settings::{Direction, Editor};
use crate::ui::widgets::overlay_scrollbar::{notify_owner, scroll_region};
use gpui_kit::base::ScrollbarAxis;
use moiren_i18n::t;
use moiren_ui_kit::widgets::segmented::{Segment, SegmentedControl};

/// Whether saving the device draft would change this device's stored request.
/// The override's presence and the effective stream settings are compared, so
/// a global-default edit this device inherits counts too — and creating an
/// override with unchanged values still counts, because saving it changes the
/// stored request's shape.
pub(super) fn draft_changes_device(
    draft: &AudioSettings,
    saved: &AudioSettings,
    id: &str,
    input: bool,
) -> bool {
    let (draft_overrides, saved_overrides) = if input {
        (&draft.input_overrides, &saved.input_overrides)
    } else {
        (&draft.output_overrides, &saved.output_overrides)
    };
    if draft_overrides.contains_key(id) != saved_overrides.contains_key(id) {
        return true;
    }
    if input {
        draft.effective_input(id) != saved.effective_input(id)
    } else {
        draft.effective_output(id) != saved.effective_output(id)
    }
}

/// The inspected device's configuration and monitoring (design 23 §3.3). The
/// chrome is the shared inspector column's flush panel — the same `panel()`
/// language the empty state uses, not a floating card inside the column —
/// with the draft footer pinned under the scrolled content.
pub(super) fn inspector(shell: &StudioShell, cx: &Context<StudioShell>) -> AnyElement {
    let input = shell.devices.device_tab == DeviceTab::Inputs;
    let direction = if input {
        Direction::Input
    } else {
        Direction::Output
    };
    let id = shell
        .devices
        .selected_device
        .as_deref()
        .expect("inspected device");
    let state = shell.state.read(cx);
    let snapshot = &state.snapshot;
    let draft = &shell.settings.editor.device;
    // Two independent facts: what is saved (the snapshot), and what the draft
    // would save. The badges and summaries below read the saved side; the
    // draft edits appear only as an explicitly unsaved change.
    let saved_override = if input {
        snapshot.audio_settings.input_overrides.contains_key(id)
    } else {
        snapshot.audio_settings.output_overrides.contains_key(id)
    };
    let draft_override = if input {
        draft.audio.input_overrides.contains_key(id)
    } else {
        draft.audio.output_overrides.contains_key(id)
    };
    let unsaved = draft_changes_device(&draft.audio, &snapshot.audio_settings, id, input);
    let backend = physical_device_backend(id);
    let name = physical_device_row(&snapshot.catalog, id, input)
        .map(|row| row.name.clone())
        .unwrap_or_else(|| t!("Unavailable device").to_string());
    let saved_stream = if input {
        snapshot.audio_settings.effective_input(id)
    } else {
        snapshot.audio_settings.effective_output(id)
    };
    let draft_stream = if input {
        draft.audio.effective_input(id)
    } else {
        draft.audio.effective_output(id)
    };
    let identity = inspector_identity(
        if input {
            t!("Input configuration")
        } else {
            t!("Output configuration")
        },
        if input {
            theme::node::SOURCE
        } else {
            theme::node::SINK
        },
        heading(name).truncate(),
    )
    .child(detail(&t!("Backend"), t!(backend.title())));
    let requested = || {
        let saved_state = if saved_override {
            t!("Device override")
        } else {
            t!("Using global defaults")
        };
        let mut requested = inspector_section_body()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(theme::SPACE_1_5))
                    .child(
                        div()
                            .id("device-saved-request-state")
                            .aria_label(saved_state.clone())
                            .child(badge(saved_state, theme::border::FOCUS))
                            .gpui_test_observe(),
                    )
                    // The draft's pending change gets its own marker: it must
                    // never relabel the saved request above it.
                    .when(unsaved, |row| {
                        row.child(
                            div()
                                .id("device-unsaved-edit")
                                .aria_label(t!("Unsaved edit"))
                                .child(badge(t!("Unsaved edit"), theme::state::PENDING))
                                .gpui_test_observe(),
                        )
                    }),
            )
            .child(
                div()
                    .w_full()
                    .rounded(px(theme::RADIUS_SM))
                    .bg(theme::surface::CANVAS)
                    .px(px(theme::SPACE_2))
                    .py(px(theme::SPACE_1_5))
                    .text_role(theme::TextRole::MetricSm)
                    .text_color(theme::fg::SECONDARY)
                    .child(settings::stream_summary(backend, saved_stream)),
            );
        // Only a draft whose stream differs needs the "what saving will
        // apply" line; creating an override with unchanged values still
        // shows the unsaved marker but would just repeat the saved summary.
        if unsaved && draft_stream != saved_stream {
            let draft_summary = t!(
                "Saving will apply: %{summary}",
                summary = settings::stream_summary(backend, draft_stream)
            )
            .into_owned();
            requested = requested.child(
                div()
                    .id("device-draft-summary")
                    .aria_label(draft_summary.clone())
                    .text_role(theme::TextRole::Label)
                    .text_color(theme::state::PENDING)
                    .child(draft_summary)
                    .gpui_test_observe(),
            );
        }
        let this = cx.entity();
        let defaults_id = id.to_owned();
        let override_id = id.to_owned();
        requested = requested.child(
            SegmentedControl::new("device-override-mode")
                .disabled(shell.settings.editor.busy())
                .item(
                    Segment::new(t!("Use defaults"), !draft_override, move |_, _, cx| {
                        if draft_override {
                            this.update(cx, |shell, cx| {
                                let draft = &mut shell.settings.editor.device;
                                if input {
                                    draft.audio.input_overrides.remove(&defaults_id);
                                } else {
                                    draft.audio.output_overrides.remove(&defaults_id);
                                }
                                draft.changed();
                                shell.reset_device_buffer_text(cx);
                                cx.notify();
                            });
                        }
                    })
                    .id("device-use-defaults")
                    .icon(ActionIcon::Restore),
                )
                .item(
                    Segment::new(t!("Override"), draft_override, {
                        let this = cx.entity();
                        move |_, _, cx| {
                            if !draft_override {
                                this.update(cx, |shell, cx| {
                                    settings::device_stream_mut(
                                        &mut shell.settings.editor.device.audio,
                                        direction,
                                        &override_id,
                                    );
                                    shell.settings.editor.device.changed();
                                    cx.notify();
                                });
                            }
                        }
                    })
                    .id("device-override")
                    .icon(ActionIcon::Pencil),
                ),
        );
        if backend == AudioBackend::Asio {
            requested = requested.child(label(t!("ASIO input and output share one driver session. Their sample rate and buffer requests must agree.")));
        }
        if draft_override {
            requested = requested.child(settings::stream_editor(shell, Editor::Device, direction, Some(id), cx))
            .child(label(t!("This complete override stays independent of global defaults. Use defaults removes it when saved.")));
        } else {
            requested = requested.child(label(t!("This device follows the current global defaults. Choose Override to customize all its stream settings.")));
        }
        requested
    };
    // The monitor section (design 23 §3.3): the candidate graph's users
    // merged with the engine's live streams — two independent facts about
    // this device, shown as such. Replaces the old desired-paired "active
    // session" block, which could only speak about the legacy primary pair.
    let users_group = || {
        let device = DeviceKey::Physical {
            endpoint_id: id.to_owned(),
            input,
        };
        let users = monitor::device_users(snapshot, &device);
        let mut users_group = inspector_section_body();
        if users.is_empty() {
            users_group = users_group.child(label(t!("No nodes are bound to this device.")));
        } else {
            for row in user_rows(
                snapshot,
                &device,
                |node| {
                    (
                        SharedString::from(format!("device-user-{node:?}")),
                        SharedString::from(format!("reveal-{node:?}")),
                    )
                },
                cx,
            ) {
                users_group = users_group.child(row);
            }
            // The request the running engine actually honored on this device —
            // only meaningful while a stream is live here.
            if users
                .iter()
                .any(|user| user.state != monitor::UserState::NotRunning)
                && let Some(active) = snapshot
                    .active_audio_settings
                    .as_ref()
                    .filter(|_| snapshot.phase == SessionPhase::Running)
            {
                let active_stream = if input {
                    active.effective_input(id)
                } else {
                    active.effective_output(id)
                };
                users_group = users_group.child(detail_mono(
                    &t!("Active request"),
                    settings::stream_summary(backend, active_stream),
                ));
            }
        }
        users_group
    };
    let content = div()
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_3))
        .child(identity)
        .children(settings::open_failure_panel(snapshot, Some((id, input))))
        .child(
            inspector_sections()
                .child(inspector_section(
                    shell,
                    cx,
                    InspectorSection::RequestedSettings,
                    t!("Requested settings"),
                    Some(t!("Saved request").into_owned().into()),
                    requested,
                ))
                .child(inspector_section(
                    shell,
                    cx,
                    InspectorSection::DeviceUsers,
                    t!("Users"),
                    None,
                    users_group,
                ))
                .child(hairline()),
        );
    div()
        .id("device-override-inspector")
        .flex_none()
        .w_full()
        .h_full()
        .flex()
        .flex_col()
        .min_h_0()
        .bg(theme::surface::PANEL)
        .border_l_1()
        .border_color(theme::border::DEFAULT)
        .child(
            scroll_region(
                "scrollbar-device-override-scroll",
                &shell.devices.device_override_scroll,
                ScrollbarAxis::Vertical,
                div()
                    .id("device-override-scroll")
                    .w_full()
                    .h_full()
                    .track_scroll(&shell.devices.device_override_scroll)
                    .restrict_scroll_to_axis()
                    .overflow_y_scroll()
                    .on_scroll_wheel(notify_owner(cx.entity()))
                    .p(px(theme::SPACE_4))
                    .child(content)
                    .gpui_test_observe(),
            )
            .flex_1()
            .min_h_0(),
        )
        .child(settings::footer(shell, Editor::Device, cx))
        .gpui_test_observe()
        .into_any_element()
}
