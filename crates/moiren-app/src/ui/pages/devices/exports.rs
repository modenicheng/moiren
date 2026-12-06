use super::*;
use crate::service::{
    ExportAuthorization, ExportDirection, ExportIntent, ExportResourceState, ExportStatus,
    GraphEdit, GraphSnapshot, validate_exports,
};
use crate::ui::state::UiFailure;
use crate::ui::widgets::overlay_scrollbar::notify_owner;
use moiren_engine::node::VirtualEndpointId;
use rust_i18n::t;
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

pub(crate) struct ExportControls {
    name: Entity<component::input::InputState>,
    direction: ExportDirection,
    channels: usize,
    names: BTreeMap<VirtualEndpointId, NameDraft>,
}

struct NameDraft {
    input: Entity<component::input::InputState>,
    committed: String,
}

impl ExportControls {
    /// Every text input of the export editor: the export-name draft and one
    /// input per nested endpoint name draft. [`StudioShell::typing_focus`]
    /// and the panel hosts' nested observers consume the list, so focus
    /// checks and cache invalidation see exactly the same families.
    pub(crate) fn input_entities(&self) -> Vec<Entity<component::input::InputState>> {
        let mut inputs = vec![self.name.clone()];
        inputs.extend(self.names.values().map(|draft| draft.input.clone()));
        inputs
    }

    pub(crate) fn new(window: &mut Window, cx: &mut Context<StudioShell>) -> Self {
        let name = name_input("Moiren Playback", window, cx);
        Self {
            name,
            direction: ExportDirection::Playback,
            channels: 2,
            names: BTreeMap::new(),
        }
    }
}

fn name_input(
    value: &str,
    window: &mut Window,
    cx: &mut Context<StudioShell>,
) -> Entity<component::input::InputState> {
    let input = cx.new(|cx| component::input::InputState::new(window, cx).default_value(value));
    cx.subscribe(&input, |_, _, _: &component::input::InputEvent, cx| {
        cx.notify()
    })
    .detach();
    input
}

enum IntentEdit {
    Rename(String),
    Channels(usize),
    Enabled(bool),
    Remove,
}

fn create_export(
    graph: &GraphSnapshot,
    endpoint_id: VirtualEndpointId,
    direction: ExportDirection,
    name: &str,
    channels: usize,
) -> Result<Vec<ExportIntent>, String> {
    let mut exports = graph.exports.clone();
    exports.push(ExportIntent {
        endpoint_id,
        direction,
        name: name.into(),
        channels,
        enabled: true,
        binding: None,
    });
    validate_exports(&exports, &graph.graph)?;
    Ok(exports)
}

fn edit_export(
    graph: &GraphSnapshot,
    endpoint_id: VirtualEndpointId,
    edit: IntentEdit,
) -> Result<Vec<ExportIntent>, String> {
    let mut exports = graph.exports.clone();
    let export = exports
        .iter_mut()
        .find(|export| export.endpoint_id == endpoint_id)
        .ok_or(t!("The virtual device is no longer in this project's graph").to_string())?;
    match edit {
        IntentEdit::Rename(name) => export.name = name,
        IntentEdit::Channels(channels) => export.channels = channels,
        IntentEdit::Enabled(enabled) => export.enabled = enabled,
        IntentEdit::Remove => exports.retain(|export| export.endpoint_id != endpoint_id),
    }
    validate_exports(&exports, &graph.graph)?;
    Ok(exports)
}

impl StudioShell {
    pub(crate) fn sync_export_controls(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.presentation.page() != Page::Devices
            || self.devices.device_tab != DeviceTab::Exports
        {
            return;
        }
        let exports = self.state.read(cx).snapshot.graph.exports.clone();
        self.devices
            .export_controls
            .names
            .retain(|id, _| exports.iter().any(|export| export.endpoint_id == *id));
        for export in exports {
            let draft = self
                .devices
                .export_controls
                .names
                .entry(export.endpoint_id)
                .or_insert_with(|| NameDraft {
                    input: name_input(&export.name, window, cx),
                    committed: export.name.clone(),
                });
            // Keep unsubmitted text through service polls and validation errors.
            if draft.committed != export.name
                && !draft.input.read(cx).focus_handle(cx).is_focused(window)
            {
                draft.input.update(cx, |input, cx| {
                    input.set_value(export.name.clone(), window, cx)
                });
                draft.committed = export.name;
            }
        }
    }

    fn submit_export_edit(
        &mut self,
        id: VirtualEndpointId,
        edit: IntentEdit,
        cx: &mut Context<Self>,
    ) {
        let result = edit_export(&self.state.read(cx).snapshot.graph, id, edit);
        self.dispatch_exports(result, cx);
    }

    fn dispatch_exports(
        &mut self,
        exports: Result<Vec<ExportIntent>, String>,
        cx: &mut Context<Self>,
    ) {
        self.state.update(cx, |state, _| {
            if state.pending_request {
                return;
            }
            match exports {
                Ok(exports) => {
                    state.dispatch(AppRequest::EditGraph(GraphEdit::SetExports(exports)))
                }
                Err(reason) => state.dispatch_error = Some(UiFailure::ExportInvalid { reason }),
            }
        });
        cx.notify();
    }
}

/// The Exports tab's column: what virtual devices are and how their status
/// reads (the page's documentation cluster), the creation card, then one
/// card per device. Help sits with the reading, action warnings sit on the
/// cards whose actions they qualify.
pub(super) fn list(shell: &StudioShell, cx: &Context<StudioShell>) -> Stateful<Div> {
    let state = shell.state.read(cx);
    let snapshot = &state.snapshot;
    let mut list = div()
        .id("virtual-export-list")
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .gap(px(theme::SPACE_3))
        .overflow_y_scroll()
        .track_scroll(&shell.devices.exports_scroll)
        .restrict_scroll_to_axis()
        .on_scroll_wheel(notify_owner(cx.entity()))
        .child(heading(t!("Virtual devices")))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(theme::SPACE_1_5))
                .child(label(t!("Virtual speaker: other apps play into a Moiren input. Virtual microphone: a Moiren output feeds other apps. Choose this device on a Graph input/output node; each IO node belongs to one virtual device.")))
                .child(label(t!("Virtual playback uses usbip-win2. Moiren does not change the system default output or application output settings.")))
                .child(label(t!("Endpoint presence is not evidence of audio flowing. Stop keeps endpoints present with gates closed.")))
                .child(
                    div()
                        .id("export-default-help")
                        .aria_label(t!(DEFAULT_ELIGIBILITY_HELP))
                        .child(label(t!(DEFAULT_ELIGIBILITY_HELP)))
                        .gpui_test_observe(),
                ),
        )
        .child(creation_controls(shell, cx));
    if snapshot.exports.is_empty() {
        list = list.child(empty_state(
            "export-list-empty",
            "icons/speaker.svg",
            Some(t!("No virtual devices yet").into()),
            t!("Create one above; it starts unbound."),
        ));
    }
    for status in &snapshot.exports {
        list = list.child(export_row(shell, status, cx));
    }
    list
}

const DEFAULT_ELIGIBILITY_HELP: &str = "Microphone default eligibility is permission on this computer only, not saved in the project. Off prevents both Windows automatic and user manual default selection. On only permits eligibility; it does not set a Windows default.";

fn creation_controls(shell: &StudioShell, cx: &Context<StudioShell>) -> impl IntoElement {
    let pending = shell.state.read(cx).pending_request;
    let mut choices = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(theme::SPACE_1_5));
    for (id, title, direction) in [
        (
            "export-create-playback",
            t!("Playback"),
            ExportDirection::Playback,
        ),
        (
            "export-create-microphone",
            t!("Microphone"),
            ExportDirection::Microphone,
        ),
    ] {
        let this = cx.entity();
        choices = choices.child(
            button(id, title)
                .variant(if shell.devices.export_controls.direction == direction {
                    ButtonVariant::Primary
                } else {
                    ButtonVariant::Secondary
                })
                .disabled(pending)
                .on_click(move |_, _, cx| {
                    this.update(cx, |shell, cx| {
                        shell.devices.export_controls.direction = direction;
                        cx.notify();
                    });
                }),
        );
    }
    let mut channels = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(theme::SPACE_1_5));
    for (id, title, channel_count) in [
        ("export-create-mono", t!("Mono"), 1),
        ("export-create-stereo", t!("Stereo"), 2),
    ] {
        let this = cx.entity();
        channels = channels.child(
            button(id, title)
                .variant(if shell.devices.export_controls.channels == channel_count {
                    ButtonVariant::Primary
                } else {
                    ButtonVariant::Secondary
                })
                .disabled(pending)
                .on_click(move |_, _, cx| {
                    this.update(cx, |shell, cx| {
                        shell.devices.export_controls.channels = channel_count;
                        cx.notify();
                    });
                }),
        );
    }
    let this = cx.entity();
    card("export-create-panel")
        .gap(px(theme::SPACE_3))
        .child(section_title(t!("Create virtual device")))
        .child(settings::row(&t!("Type"), choices))
        .child(settings::row(&t!("Channels"), channels))
        .child(label(t!(
            "Endpoint name (1-63 UTF-16 units; no control characters)"
        )))
        .child(
            component::input::Input::new(&shell.devices.export_controls.name)
                .id("export-create-name")
                .bg(theme::controls::RAISED)
                .text_color(theme::TEXT)
                .border_color(theme::BORDER),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(theme::SPACE_2))
                .child(
                    button("export-create", t!("Create"))
                        .variant(ButtonVariant::Primary)
                        .disabled(
                            pending
                                || shell.state.read(cx).snapshot.graph.exports.len()
                                    >= crate::service::MAX_EXPORTS,
                        )
                        .on_click(move |_, _, cx| {
                            this.update(cx, |shell, cx| {
                                // Use GPUI's public UUID type; persist its ordered bytes, never a native token.
                                let id = VirtualEndpointId::from_bytes(
                                    *gpui_kit::accesskit::Uuid::new_v4().as_bytes(),
                                );
                                let name = shell.devices.export_controls.name.read(cx).value();
                                let graph = &shell.state.read(cx).snapshot.graph;
                                let result = create_export(
                                    graph,
                                    id,
                                    shell.devices.export_controls.direction,
                                    &name,
                                    shell.devices.export_controls.channels,
                                );
                                shell.dispatch_exports(result, cx);
                            });
                        }),
                ),
        )
        .gpui_test_observe()
}

fn export_row(
    shell: &StudioShell,
    status: &ExportStatus,
    cx: &Context<StudioShell>,
) -> impl IntoElement {
    let state = shell.state.read(cx);
    let snapshot = &state.snapshot;
    let graph = &snapshot.graph;
    let id = status.intent.endpoint_id;
    let desired = graph.exports.iter().find(|export| export.endpoint_id == id);
    let mut row = card(SharedString::from(format!("export-row-{id}")))
        .gap(px(theme::SPACE_3))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(theme::SPACE_2))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(heading(status.intent.name.clone()).min_w_0().truncate()),
                )
                .when_some(desired, |row, desired| {
                    // Candidate configuration, not a live fact: the accent
                    // marks "configured on" while cyan stays reserved for
                    // the page's live-stream badges (In use / Running).
                    row.child(if desired.enabled {
                        badge(t!("Enabled"), theme::controls::FOCUS)
                    } else {
                        badge(t!("Disabled"), theme::TEXT_MUTED)
                    })
                }),
        )
        // Direction and channel shape; the endpoint's name (the field below)
        // is the identity the rest of the system shows, so the raw endpoint
        // id stays off the screen.
        .child(caption(format!(
            "{} / {}",
            t!(status.intent.direction.title()),
            if status.intent.channels == 1 {
                t!("Mono")
            } else {
                t!("Stereo")
            }
        )))
        .child(hairline())
        .child(
            div()
                .flex()
                .flex_col()
                .child(detail(
                    &t!("Endpoint"),
                    match status.resource {
                        ExportResourceState::Unavailable => t!("Unavailable"),
                        ExportResourceState::Absent => t!("Absent"),
                        ExportResourceState::Creating => t!("Creating"),
                        ExportResourceState::Present => t!("Present (not a flow signal)"),
                        ExportResourceState::Removing => {
                            t!("Removing / awaiting confirmation")
                        }
                    },
                ))
                .child(detail(
                    &t!("Gate admission"),
                    if status.gate_open {
                        t!("Open (not a flow signal)")
                    } else {
                        t!("Closed")
                    },
                ))
                .child(detail(
                    &t!("Engine-confirmed binding"),
                    if status.active_revision.is_some() {
                        t!("Active").to_string()
                    } else {
                        t!("Inactive").into()
                    },
                )),
        );
    if let Some(desired) = desired {
        row = row.child(hairline());
        let mut shape = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(theme::SPACE_2))
            .child(label(t!("Channels")));
        for (key, title, channels) in [("mono", t!("Mono"), 1), ("stereo", t!("Stereo"), 2)] {
            let this = cx.entity();
            shape = shape.child(
                button(SharedString::from(format!("export-{key}-{id}")), title)
                    .variant(if desired.channels == channels {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Secondary
                    })
                    .disabled(state.pending_request || desired.channels == channels)
                    .on_click(move |_, _, cx| {
                        this.update(cx, |shell, cx| {
                            shell.submit_export_edit(id, IntentEdit::Channels(channels), cx);
                        });
                    }),
            );
        }
        row = row.child(shape);
        if let Some(draft) = shell.devices.export_controls.names.get(&id) {
            let this = cx.entity();
            row = row.child(label(t!("Endpoint name"))).child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(theme::SPACE_2))
                    .child(
                        component::input::Input::new(&draft.input)
                            .id(SharedString::from(format!("export-name-{id}")))
                            .flex_1()
                            .min_w_0()
                            .bg(theme::controls::RAISED)
                            .text_color(theme::TEXT)
                            .border_color(theme::BORDER),
                    )
                    .child(
                        button(
                            SharedString::from(format!("export-rename-{id}")),
                            t!("Rename"),
                        )
                        .disabled(
                            state.pending_request
                                || draft.input.read(cx).value().as_ref() == desired.name,
                        )
                        .on_click(move |_, _, cx| {
                            this.update(cx, |shell, cx| {
                                if let Some(draft) = shell.devices.export_controls.names.get(&id) {
                                    let name = draft.input.read(cx).value().to_string();
                                    shell.submit_export_edit(id, IntentEdit::Rename(name), cx);
                                }
                            });
                        }),
                    ),
            );
        }
        let enabled = !desired.enabled;
        let this = cx.entity();
        let remove = cx.entity();
        row = row.child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(theme::SPACE_1_5))
                .child(
                    button(
                        SharedString::from(format!("export-toggle-{id}")),
                        if desired.enabled {
                            t!("Disable")
                        } else {
                            t!("Enable")
                        },
                    )
                    .disabled(state.pending_request)
                    .on_click(move |_, _, cx| {
                        this.update(cx, |shell, cx| {
                            shell.submit_export_edit(id, IntentEdit::Enabled(enabled), cx)
                        });
                    }),
                )
                .child(
                    button(
                        SharedString::from(format!("export-remove-{id}")),
                        t!("Remove"),
                    )
                    .disabled(state.pending_request)
                    .on_click(move |_, _, cx| {
                        remove.update(cx, |shell, cx| {
                            shell.submit_export_edit(id, IntentEdit::Remove, cx)
                        });
                    }),
                ),
        );
        // The eligibility switch closes the control group and the warning
        // sums the group up (channels, name, eligibility all retire the
        // endpoint); the read-only users section follows the hairline.
        if desired.direction == ExportDirection::Microphone {
            row = row.child(default_control(shell, status, cx));
        }
        if let Some(issue) = status.issue {
            row = row.child(label(super::super::graph::vad_sessions::export_issue(
                issue,
            )));
        }
        row = row.child(label(t!("Changing channels, a name, or eligibility safely retires and recreates the endpoint; clear or change the binding on the Graph IO node first.")));
        row = row.child(hairline());
        let users = monitor::device_users(snapshot, &DeviceKey::Virtual(id));
        let mut block = div()
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_2))
            .child(section_title(t!("Users")));
        if users.is_empty() {
            block = block.child(
                div()
                    .id(SharedString::from(format!("export-users-empty-{id}")))
                    .child(label(t!(
                        "Unbound. Choose this device on a Graph input/output node."
                    )))
                    .gpui_test_observe(),
            );
        } else {
            for user_row in user_rows(
                snapshot,
                &DeviceKey::Virtual(id),
                |node| {
                    (
                        SharedString::from(format!("export-user-{id}-{node:?}")),
                        SharedString::from(format!("export-reveal-{id}-{node:?}")),
                    )
                },
                cx,
            ) {
                block = block.child(user_row);
            }
        }
        row = row.child(block);
    } else {
        row = row.child(label(t!("Removed from the graph. The service retains lifecycle tracking until safe retirement is confirmed.")));
    }
    row.gpui_test_observe()
}

fn default_control(
    shell: &StudioShell,
    status: &ExportStatus,
    cx: &Context<StudioShell>,
) -> ActionButton {
    let this = cx.entity();
    let id = status.intent.endpoint_id;
    button(
        SharedString::from(format!("export-default-{id}")),
        if status.allow_default {
            t!("Revoke local default eligibility")
        } else {
            t!("Allow default eligibility on this computer")
        },
    )
    .disabled(shell.state.read(cx).pending_request)
    .on_click(move |_, _, cx| {
        this.update(cx, |shell, cx| {
            if shell.state.read(cx).pending_request {
                return;
            }
            let Some(status) = shell
                .state
                .read(cx)
                .snapshot
                .exports
                .iter()
                .find(|status| status.intent.endpoint_id == id)
            else {
                return;
            };
            let allow_default = !status.allow_default;
            let mut authorizations = shell.preferences.values.export_authorizations.clone();
            if let Some(value) = authorizations
                .iter_mut()
                .find(|value| value.endpoint_id == id)
            {
                value.allow_default = allow_default;
            } else {
                authorizations.push(ExportAuthorization {
                    endpoint_id: id,
                    allow_default,
                });
            }
            let result = shell.state.update(cx, |state, _| {
                state.try_dispatch(AppRequest::SetExportAuthorizations(authorizations.clone()))
            });
            if result.is_ok() {
                shell.preferences.values.export_authorizations = authorizations;
                shell.save_preferences(cx);
            }
            cx.notify();
        });
    })
}
