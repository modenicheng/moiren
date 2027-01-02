use super::*;
use crate::service::{
    ExportDirection, ExportIntent, ExportIssue, ExportResourceState, ExportStatus, GraphEdit,
    GraphSnapshot, validate_exports,
};
use crate::ui::state::UiFailure;
use crate::ui::widgets::overlay_scrollbar::notify_owner;
use moiren_engine::node::VirtualEndpointId;
use moiren_i18n::t;
use moiren_ui_kit::widgets::segmented::{Segment, SegmentedControl};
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
        let name = cx.new(|cx| {
            component::input::InputState::new(window, cx).default_value("Moiren Playback")
        });
        cx.subscribe(
            &name,
            |shell, _, event: &component::input::InputEvent, cx| {
                if matches!(event, component::input::InputEvent::PressEnter { .. }) {
                    shell.submit_create_export(cx);
                } else {
                    cx.notify();
                }
            },
        )
        .detach();
        Self {
            name,
            direction: ExportDirection::Playback,
            channels: 2,
            names: BTreeMap::new(),
        }
    }
}

fn endpoint_name_input(
    id: VirtualEndpointId,
    value: &str,
    window: &mut Window,
    cx: &mut Context<StudioShell>,
) -> Entity<component::input::InputState> {
    let input = cx.new(|cx| component::input::InputState::new(window, cx).default_value(value));
    cx.subscribe(
        &input,
        move |shell, _, event: &component::input::InputEvent, cx| {
            if matches!(event, component::input::InputEvent::PressEnter { .. }) {
                shell.submit_rename_export(id, cx);
            } else {
                cx.notify();
            }
        },
    )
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
        let (pending, exports) = {
            let state = self.state.read(cx);
            (state.pending_request, state.snapshot.graph.exports.clone())
        };
        if !pending
            && self
                .devices
                .selected_export
                .is_some_and(|selected| !exports.iter().any(|e| e.endpoint_id == selected))
        {
            self.devices.selected_export = None;
        }
        self.devices
            .export_controls
            .names
            .retain(|id, _| exports.iter().any(|export| export.endpoint_id == *id));
        for export in exports {
            let id = export.endpoint_id;
            let draft = self
                .devices
                .export_controls
                .names
                .entry(id)
                .or_insert_with(|| NameDraft {
                    input: endpoint_name_input(id, &export.name, window, cx),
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

    pub(super) fn submit_create_export(&mut self, cx: &mut Context<Self>) {
        let (pending, count) = {
            let state = self.state.read(cx);
            (state.pending_request, state.snapshot.graph.exports.len())
        };
        if pending || count >= crate::service::MAX_EXPORTS {
            return;
        }
        // Use GPUI's public UUID type; persist its ordered bytes, never a native token.
        let id = VirtualEndpointId::from_bytes(*gpui_kit::accesskit::Uuid::new_v4().as_bytes());
        let name = self.devices.export_controls.name.read(cx).value();
        let result = create_export(
            &self.state.read(cx).snapshot.graph,
            id,
            self.devices.export_controls.direction,
            &name,
            self.devices.export_controls.channels,
        );
        match result {
            Ok(mut exports) => {
                let intent = exports.pop().expect("new device");
                self.state.update(cx, |state, _| {
                    state.dispatch(AppRequest::CreateVirtualDevice(intent));
                });
                self.devices.selected_export = Some(id);
                self.open_inspector();
                cx.notify();
            }
            Err(error) => self.dispatch_exports(Err(error), cx),
        }
    }

    pub(super) fn submit_rename_export(&mut self, id: VirtualEndpointId, cx: &mut Context<Self>) {
        let pending = self.state.read(cx).pending_request;
        if pending {
            return;
        }
        let Some(name) = self
            .devices
            .export_controls
            .names
            .get(&id)
            .map(|draft| draft.input.read(cx).value().to_string())
        else {
            return;
        };
        let unchanged = self
            .state
            .read(cx)
            .snapshot
            .graph
            .exports
            .iter()
            .find(|export| export.endpoint_id == id)
            .is_some_and(|export| export.name == name);
        if unchanged {
            return;
        }
        self.submit_export_edit(id, IntentEdit::Rename(name), cx);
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

/// The Exports tab's master column: page header, compact creation bar, and
/// clickable device rows that open their configuration & users in the inspector.
pub(super) fn list(shell: &StudioShell, cx: &Context<StudioShell>) -> Stateful<Div> {
    let state = shell.state.read(cx);
    let snapshot = &state.snapshot;
    let mut column = div()
        .id("virtual-export-column")
        .flex()
        .flex_col()
        .w_full()
        .min_w_0()
        .gap(px(theme::SPACE_3))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(theme::SPACE_1))
                .child(heading(t!("Virtual devices")))
                .child(label(t!(
                    "Create virtual speakers and microphones via usbip-win2, then bind them on Graph nodes."
                ))),
        )
        .child(creation_controls(shell, cx));
    if snapshot.exports.is_empty() {
        column = column.child(div().py(px(theme::SPACE_4)).child(empty_state(
            "export-list-empty",
            ActionIcon::Volume.path(),
            Some(t!("No virtual devices yet").into()),
            t!("Create one above; it starts unbound."),
        )));
    } else {
        let mut rows = div()
            .flex()
            .flex_col()
            .w_full()
            .min_w_0()
            .gap(px(theme::SPACE_2));
        for status in &snapshot.exports {
            rows = rows.child(export_row(shell, status, cx));
        }
        column = column.child(rows);
    }
    div()
        .id("virtual-export-list")
        .size_full()
        .overflow_y_scroll()
        .track_scroll(&shell.devices.exports_scroll)
        .restrict_scroll_to_axis()
        .on_scroll_wheel(notify_owner(cx.entity()))
        .child(
            div()
                .w_full()
                .min_w_0()
                .px(px(theme::SPACE_4))
                .py(px(theme::SPACE_6))
                .child(ReadingColumn::new().child(column.gpui_test_observe())),
        )
}

fn creation_controls(shell: &StudioShell, cx: &Context<StudioShell>) -> impl IntoElement {
    let pending = shell.state.read(cx).pending_request;
    let at_limit = shell.state.read(cx).snapshot.graph.exports.len() >= crate::service::MAX_EXPORTS;
    let mut direction_choices = SegmentedControl::new("export-create-direction").disabled(pending);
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
        direction_choices = direction_choices.item(
            Segment::new(
                title,
                shell.devices.export_controls.direction == direction,
                move |_, _, cx| {
                    this.update(cx, |shell, cx| {
                        if shell.devices.export_controls.direction != direction {
                            shell.devices.export_controls.direction = direction;
                            cx.notify();
                        }
                    });
                },
            )
            .id(id),
        );
    }
    let mut channel_choices = SegmentedControl::new("export-create-channels").disabled(pending);
    for (id, title, channel_count) in [
        ("export-create-mono", t!("Mono"), 1),
        ("export-create-stereo", t!("Stereo"), 2),
    ] {
        let this = cx.entity();
        channel_choices = channel_choices.item(
            Segment::new(
                title,
                shell.devices.export_controls.channels == channel_count,
                move |_, _, cx| {
                    this.update(cx, |shell, cx| {
                        if shell.devices.export_controls.channels != channel_count {
                            shell.devices.export_controls.channels = channel_count;
                            cx.notify();
                        }
                    });
                },
            )
            .id(id),
        );
    }
    let this = cx.entity();
    CardShell::stack()
        .id("export-create-panel")
        .gap(px(theme::SPACE_3))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(theme::SPACE_2))
                .child(SectionTitle::group(t!("Create virtual device")))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(theme::SPACE_2))
                        .child(direction_choices)
                        .child(channel_choices),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(theme::SPACE_2))
                .child(
                    div()
                        .id("export-create-name-wrap")
                        .flex_1()
                        .min_w_0()
                        .on_action(|_: &component::input::Enter, _, _| {})
                        .tooltip(|window, cx| {
                            component::tooltip::Tooltip::new(
                                t!("Endpoint name (1-63 UTF-16 units; no control characters)")
                                    .into_owned(),
                            )
                            .build(window, cx)
                        })
                        .child(
                            crate::ui::widgets::text_input(&shell.devices.export_controls.name)
                                .id("export-create-name"),
                        ),
                )
                .child(
                    button("export-create", t!("Create"))
                        .icon(ActionIcon::Plus)
                        .variant(ButtonVariant::Primary)
                        .disabled(pending || at_limit)
                        .on_click(move |_, _, cx| {
                            this.update(cx, |shell, cx| shell.submit_create_export(cx));
                        }),
                ),
        )
}

fn device_status(
    status: &ExportStatus,
    desired: Option<&ExportIntent>,
) -> Option<std::borrow::Cow<'static, str>> {
    if status.resource == ExportResourceState::Removing {
        return Some(t!("Removing from Windows"));
    }
    let Some(desired) = desired else {
        return Some(t!("Waiting to remove from Windows"));
    };
    if !desired.enabled {
        return Some(match status.resource {
            ExportResourceState::Absent | ExportResourceState::Unavailable => t!("Closed"),
            _ => t!("Waiting to remove from Windows"),
        });
    }
    match status.resource {
        ExportResourceState::Unavailable => Some(status.issue.map_or_else(
            || t!("Virtual device unavailable"),
            super::super::graph::vad_sessions::export_issue,
        )),
        ExportResourceState::Absent | ExportResourceState::Creating => {
            Some(t!("Adding to Windows"))
        }
        ExportResourceState::Present => {
            let observed = status.windows_name.as_ref();
            if observed.is_none_or(|name| name.mmdevice_id.is_none()) {
                return Some(t!("Waiting for Windows to discover the device"));
            }
            // The requested name is not proof that Windows accepted it. Report
            // the endpoint's own name whenever it differs.
            let display = observed.and_then(|name| name.name.as_deref());
            let diverged = display.is_some_and(|display| {
                !crate::service::display_name_matches(display, &desired.name)
            });
            diverged.then(|| {
                t!(
                    "Windows still shows %{name}",
                    name = display.unwrap_or_default()
                )
            })
        }
        ExportResourceState::Removing => unreachable!("handled above"),
    }
}

fn export_row(
    shell: &StudioShell,
    status: &ExportStatus,
    cx: &Context<StudioShell>,
) -> impl IntoElement {
    let state = shell.state.read(cx);
    let snapshot = &state.snapshot;
    let id = status.intent.endpoint_id;
    let desired = snapshot
        .graph
        .exports
        .iter()
        .find(|export| export.endpoint_id == id);
    let selected = shell.devices.selected_export == Some(id);
    let enabled = desired.is_some_and(|intent| intent.enabled);
    let unavailable = status.resource == ExportResourceState::Unavailable;
    let users = monitor::device_users(snapshot, &DeviceKey::Virtual(id));
    let live = users
        .iter()
        .filter(|user| user.state != monitor::UserState::NotRunning)
        .count();
    let bound_idle = users.len() - live;
    let status_message = device_status(status, desired);
    let icon = if status.intent.direction == ExportDirection::Playback {
        ActionIcon::Volume
    } else {
        ActionIcon::Mic
    };
    let icon_tint = if unavailable {
        theme::status::DANGER
    } else if !enabled {
        theme::fg::MUTED
    } else if matches!(
        status.resource,
        ExportResourceState::Absent | ExportResourceState::Creating | ExportResourceState::Removing
    ) {
        theme::state::PENDING
    } else if live > 0 {
        theme::status::SUCCESS
    } else if status.intent.direction == ExportDirection::Playback {
        theme::node::SOURCE
    } else {
        theme::node::SINK
    };
    let subtitle = if let Some(msg) = status_message {
        div()
            .min_w_0()
            .truncate()
            .text_role(theme::TextRole::Label)
            .text_color(if unavailable {
                theme::status::DANGER
            } else {
                theme::state::PENDING
            })
            .child(msg)
    } else if live > 0 {
        caption(t!("In use ×%{count}", count = live))
            .min_w_0()
            .truncate()
    } else if bound_idle > 0 {
        caption(t!("Bound ×%{count}", count = bound_idle))
            .min_w_0()
            .truncate()
    } else {
        caption(t!("Unbound")).min_w_0().truncate()
    };
    let channel_tag = if status.intent.channels == 1 {
        t!("Mono")
    } else {
        t!("Stereo")
    };
    let this = cx.entity();
    div()
        .id(SharedString::from(format!("export-row-{id}")))
        .relative()
        .w_full()
        .rounded(px(theme::RADIUS_MD))
        .border_1()
        .border_color(if selected {
            theme::border::FOCUS
        } else if unavailable && enabled {
            theme::status::DANGER
        } else {
            theme::border::HAIRLINE
        })
        .bg(if selected {
            theme::surface::RAISED
        } else {
            theme::surface::PANEL
        })
        .px(px(theme::SPACE_3))
        .py(px(10.))
        .cursor_pointer()
        .hover(|style| style.bg(theme::surface::RAISED))
        .on_click(move |_, _, cx| {
            this.update(cx, |shell, cx| {
                shell.devices.selected_export = Some(id);
                shell.open_inspector();
                cx.notify();
            });
        })
        .when(selected, |card| {
            card.child(
                div()
                    .absolute()
                    .left(px(0.))
                    .top(px(theme::SPACE_2))
                    .bottom(px(theme::SPACE_2))
                    .w(px(theme::ACCENT_BAR_W))
                    .rounded(px(1.))
                    .bg(theme::border::FOCUS),
            )
        })
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(theme::SPACE_3))
                .child(device_icon_tile(icon, icon_tint, selected))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(theme::SPACE_0_5))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(theme::SPACE_1_5))
                                .min_w_0()
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_role(theme::TextRole::Body)
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(if enabled {
                                            theme::fg::PRIMARY
                                        } else {
                                            theme::fg::SECONDARY
                                        })
                                        .child(status.intent.name.clone()),
                                )
                                .child(RoutingTag::new(t!(status.intent.direction.title())))
                                .child(RoutingTag::new(channel_tag)),
                        )
                        .child(subtitle),
                )
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(theme::SPACE_1_5))
                        .child(if !enabled {
                            badge(t!("Disabled"), theme::fg::MUTED)
                        } else if unavailable {
                            badge(t!("Unavailable"), theme::status::DANGER)
                        } else if live > 0 {
                            badge(t!("In use ×%{count}", count = live), theme::status::SUCCESS)
                        } else if bound_idle > 0 {
                            badge(
                                t!("Bound ×%{count}", count = bound_idle),
                                theme::fg::SECONDARY,
                            )
                        } else if status.resource == ExportResourceState::Present {
                            badge(t!("Active"), theme::fg::SECONDARY)
                        } else {
                            badge(t!("Adding to Windows"), theme::state::PENDING)
                        })
                        .child(
                            component::Icon::default()
                                .path(ActionIcon::ChevronRight.path())
                                .size(px(theme::ICON_SM))
                                .text_color(if selected {
                                    theme::border::FOCUS
                                } else {
                                    theme::fg::MUTED
                                })
                                .flex_none(),
                        ),
                ),
        )
        .gpui_test_observe()
}

/// The selected virtual device's detail inspector: identity, status notice,
/// editable endpoint settings, read-only user list, and application volumes.
pub(super) fn inspector(
    shell: &StudioShell,
    id: VirtualEndpointId,
    cx: &Context<StudioShell>,
) -> AnyElement {
    let state = shell.state.read(cx);
    let snapshot = &state.snapshot;
    let Some(status) = snapshot
        .exports
        .iter()
        .find(|item| item.intent.endpoint_id == id)
    else {
        return inspector_hint(
            shell,
            ActionIcon::Plug.path(),
            t!("Create and configure virtual devices here. Bind them on Graph input/output nodes."),
            cx,
        );
    };
    let desired = snapshot
        .graph
        .exports
        .iter()
        .find(|export| export.endpoint_id == id);
    let accent = if status.intent.direction == ExportDirection::Playback {
        theme::node::SOURCE
    } else {
        theme::node::SINK
    };
    let identity = inspector_identity(
        t!(status.intent.direction.title()),
        accent,
        heading(status.intent.name.clone()).truncate(),
    );
    let status_message = device_status(status, desired);
    let can_retry =
        desired.is_some_and(|d| d.enabled) && status.issue.is_some_and(ExportIssue::retryable);
    let channel_summary = if status.intent.channels == 1 {
        t!("Mono")
    } else {
        t!("Stereo")
    };
    let settings_section = || {
        let mut body = inspector_section_body();
        if let Some(desired) = desired {
            let desired_channels = desired.channels;
            let mut shape = SegmentedControl::new(format!("export-channels-{id}"))
                .disabled(state.pending_request);
            for (key, title, channels) in [("mono", t!("Mono"), 1), ("stereo", t!("Stereo"), 2)] {
                let this = cx.entity();
                shape = shape.item(
                    Segment::new(title, desired_channels == channels, move |_, _, cx| {
                        if desired_channels != channels {
                            this.update(cx, |shell, cx| {
                                shell.submit_export_edit(id, IntentEdit::Channels(channels), cx);
                            });
                        }
                    })
                    .id(SharedString::from(format!("export-{key}-{id}"))),
                );
            }
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(theme::SPACE_2))
                    .child(label(t!("Channels")))
                    .child(shape),
            );
            if let Some(draft) = shell.devices.export_controls.names.get(&id) {
                let this = cx.entity();
                body = body.child(label(t!("Endpoint name"))).child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(theme::SPACE_2))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .on_action(|_: &component::input::Enter, _, _| {})
                                .child(
                                    crate::ui::widgets::text_input(&draft.input)
                                        .id(SharedString::from(format!("export-name-{id}"))),
                                ),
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
                                this.update(cx, |shell, cx| shell.submit_rename_export(id, cx));
                            }),
                        ),
                );
            }
            let enabled = !desired.enabled;
            let this = cx.entity();
            let remove = cx.entity();
            body = body.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(theme::SPACE_1_5))
                    .pt(px(theme::SPACE_1))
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
                        .variant(ButtonVariant::Danger)
                        .icon(ActionIcon::Trash)
                        .disabled(state.pending_request)
                        .on_click(move |_, _, cx| {
                            remove.update(cx, |shell, cx| {
                                shell.submit_export_edit(id, IntentEdit::Remove, cx)
                            });
                        }),
                    ),
            );
        }
        body
    };
    let users_section = || {
        let users = monitor::device_users(snapshot, &DeviceKey::Virtual(id));
        let mut block = inspector_section_body();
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
        if let Some(desired) = desired
            && desired.enabled
            && desired.direction == ExportDirection::Playback
            && status.resource == ExportResourceState::Present
        {
            block = block
                .child(hairline())
                .child(super::super::graph::vad_sessions::device_panel(
                    id, snapshot, cx,
                ));
        }
        block
    };
    panel_host(
        panel("export-inspector", &shell.inspector.read(cx).scroll)
            .child(identity)
            .when_some(status_message, |panel, message| {
                let tone = if status.resource == ExportResourceState::Unavailable {
                    NoticeBlock::danger()
                } else {
                    NoticeBlock::warning()
                };
                let mut notice = tone.body(message);
                if can_retry {
                    let owner = cx.entity();
                    notice = notice.child(
                        div().pt(px(theme::SPACE_1)).child(
                            button(
                                SharedString::from(format!("export-retry-{id}")),
                                t!("Retry"),
                            )
                            .disabled(state.pending_request)
                            .on_click(move |_, _, cx| {
                                owner.update(cx, |shell, cx| {
                                    shell.state.update(cx, |state, _| {
                                        state.dispatch(AppRequest::RetryVirtualDevice(id))
                                    });
                                    cx.notify();
                                });
                            }),
                        ),
                    );
                }
                panel.child(notice)
            })
            .child(
                inspector_sections()
                    .child(inspector_section(
                        shell,
                        cx,
                        InspectorSection::RequestedSettings,
                        t!("Requested settings"),
                        Some(channel_summary.into_owned().into()),
                        settings_section,
                    ))
                    .child(inspector_section(
                        shell,
                        cx,
                        InspectorSection::DeviceUsers,
                        t!("Users"),
                        None,
                        users_section,
                    ))
                    .child(hairline()),
            )
            .gpui_test_observe(),
    )
    .into_any_element()
}
