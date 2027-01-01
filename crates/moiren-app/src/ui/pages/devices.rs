use super::*;
use crate::service::{DeviceRow, physical_device_backend};
use crate::ui::WorkspaceTab;
use crate::ui::shell::panel::{CachedPanel, PanelHost, PublishRef};
use crate::ui::state::{input_rows, is_virtual_endpoint, output_rows, physical_device_row};
use crate::ui::widgets::layout::{CardShell, NoticeBlock, ReadingColumn, SectionTitle};
use crate::ui::widgets::overlay_scrollbar::{notify_owner, overlay_scrollbar, scroll_region};
use controls::*;
use gpui_kit::base::ScrollbarAxis;
use moiren_engine::audio_config::AudioBackend;
use moiren_i18n::t;
use std::borrow::Cow;

mod exports;
pub(crate) use exports::ExportControls;
pub(crate) mod monitor;
use monitor::DeviceKey;
mod overrides;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeviceTab {
    Inputs,
    #[default]
    Outputs,
    Exports,
    Clock,
}

/// The devices page behind a [`PanelHost`]: rebuilt only when the published
/// snapshot, the active tab, the selected device, or an export draft input
/// changed.
pub(crate) struct DevicesPanel;

#[derive(PartialEq)]
pub(crate) struct DevicesKey {
    snapshot: PublishRef<crate::service::AppSnapshot>,
    device_tab: DeviceTab,
    selected_device: Option<String>,
    /// The rows read the settings editor's device draft only for the
    /// "Unsaved edit" marker; the saved Override badge, the offline saved
    /// rows, and the summary all read the published snapshot. The draft does
    /// not compare cheaply — `AudioSettings` carries the override maps — so
    /// the key rides the draft's edit revision (`Draft::revision`) instead of
    /// cloning the value. Every draft input funnels through `Draft::changed`
    /// (the Override/Use defaults buttons and the buffer field's Change
    /// event), so the marker rebuilds on exactly those edits; see the field's
    /// doc in `settings::model` for the rationale.
    device_revision: u64,
    exports_scroll: Point<Pixels>,
    /// The device list scrolls inside the cached page (same
    /// scroll-under-cache rationale as `exports_scroll`).
    device_list_scroll: Pixels,
}

pub(crate) type DevicesPanelHost = PanelHost<DevicesPanel>;

impl CachedPanel for DevicesPanel {
    type Owner = StudioShell;
    type Key = DevicesKey;

    fn key(&self, shell: &Self::Owner, cx: &App) -> Self::Key {
        Self::Key {
            snapshot: PublishRef::new(std::sync::Arc::clone(&shell.state.read(cx).snapshot)),
            device_tab: shell.devices.device_tab,
            selected_device: shell.devices.selected_device.clone(),
            device_revision: shell.settings.editor.device.revision,
            // The export list scrolls inside the cached page; the offset
            // rides in the key so wheel steps rebuild it (the mixer's
            // precedent for scrollable containers under a cached panel).
            exports_scroll: shell.devices.exports_scroll.offset(),
            device_list_scroll: shell.devices.device_list_scroll.offset().y,
        }
    }

    fn render(
        &self,
        shell: &mut Self::Owner,
        _window: &mut Window,
        cx: &mut Context<Self::Owner>,
    ) -> AnyElement {
        list_body(shell, cx).into_any_element()
    }

    fn observe_nested(
        &self,
        owner: &Entity<Self::Owner>,
        cx: &mut Context<PanelHost<Self>>,
    ) -> Vec<Subscription> {
        // The export drafts' inputs are model entities nested in this cached
        // tree; typing must re-render through explicit observers.
        let inputs = owner.read_with(cx, |shell, _| {
            shell.devices.export_controls.input_entities()
        });
        inputs
            .into_iter()
            .map(|input| cx.observe(&input, |host, _, cx| host.notify_nested(cx)))
            .collect()
    }
}

/// The devices page's cached splice. The Exports tab stays live: its list
/// scrolls under the cached subtree, and a rebuild's scroll clamp resets the
/// tracked offset between frames (the scroll-under-cache hazard in design
/// 17) — until that has a framework-level answer, the tab keeps the
/// rebuild-every-notify behavior it always had.
/// The Devices page's shell-owned state (design 20 §4): the active tab and
/// its selection, the export editor drafts, the page's scroll containers,
/// and the cached DevicesPanel host.
pub(crate) struct DevicesPageState {
    pub(crate) device_tab: DeviceTab,
    pub(crate) selected_device: Option<String>,
    pub(crate) export_controls: ExportControls,
    pub(crate) device_list_scroll: ScrollHandle,
    pub(crate) device_override_scroll: ScrollHandle,
    pub(crate) exports_scroll: ScrollHandle,
    pub(crate) panel: Entity<DevicesPanelHost>,
}

pub(crate) fn mount(
    shell: &StudioShell,
    _window: &Window,
    cx: &Context<StudioShell>,
) -> AnyElement {
    let state = shell.state.read(cx);
    let catalog = &state.snapshot.catalog;
    let mut tabs = div()
        .id("devices-tabs")
        .role(Role::TabList)
        .flex()
        .h_full()
        .items_center()
        .gap(px(theme::SPACE_1));
    for (id, title, tab) in [
        ("devices-inputs", t!("Inputs"), DeviceTab::Inputs),
        ("devices-outputs", t!("Outputs"), DeviceTab::Outputs),
        // Design 23 §3.1: exports are the user-visible "virtual devices";
        // the code identifiers keep the historical export names.
        ("devices-exports", t!("Virtual devices"), DeviceTab::Exports),
        ("devices-clock", t!("Clock"), DeviceTab::Clock),
    ] {
        tabs = tabs.child(devices_tab(shell, cx, id, title, tab));
    }
    // Mount the active list's scrollbar outside the cached `DevicesPanel` so
    // hover and drag hitboxes stay live. The Exports tab stays uncached.
    let content = if shell.devices.device_tab == DeviceTab::Exports {
        scroll_region(
            "scrollbar-virtual-export-list",
            &shell.devices.exports_scroll,
            ScrollbarAxis::Vertical,
            exports::list(shell, cx).gpui_test_observe(),
        )
        .w_full()
        .h_full()
        .flex()
        .flex_col()
        .min_h_0()
        .into_any_element()
    } else {
        div()
            .relative()
            .w_full()
            .h_full()
            .flex()
            .flex_col()
            .min_h_0()
            .child(
                shell
                    .devices
                    .panel
                    .clone()
                    .cached(StyleRefinement::default().size_full()),
            )
            .child(overlay_scrollbar(
                &shell.devices.device_list_scroll,
                "scrollbar-device-list",
                ScrollbarAxis::Vertical,
            ))
            .into_any_element()
    };
    div()
        .id("devices-page")
        .size_full()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .overflow_hidden()
        .child(
            div()
                .flex()
                .flex_none()
                .h(px(theme::PAGE_TOOLBAR_HEIGHT))
                .items_center()
                .px(px(theme::SPACE_4))
                .child(
                    ReadingColumn::new()
                        .h_full()
                        .child(tabs.gpui_test_observe()),
                ),
        )
        .when_some(catalog.asio_error.clone(), |view, error| {
            let text = t!("ASIO discovery failed: %{error}", error = error).to_string();
            view.child(
                div()
                    .id("devices-asio-error")
                    .aria_label(text.clone())
                    .flex_none()
                    .px(px(theme::SPACE_4))
                    .pt(px(theme::SPACE_2))
                    .child(NoticeBlock::danger().body(text))
                    .gpui_test_observe(),
            )
        })
        .child(
            div()
                .flex()
                .flex_1()
                .justify_center()
                .min_h_0()
                .min_w_0()
                .p(px(theme::SPACE_4))
                .child(ReadingColumn::new().h_full().child(content)),
        )
        .gpui_test_observe()
        .into_any_element()
}

fn list_body(shell: &StudioShell, cx: &Context<StudioShell>) -> impl IntoElement {
    let state = shell.state.read(cx);
    let snapshot = &state.snapshot;
    let mut list = div()
        .id("device-list")
        .size_full()
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_2))
        .track_scroll(&shell.devices.device_list_scroll)
        .restrict_scroll_to_axis()
        .overflow_y_scroll()
        .on_scroll_wheel(notify_owner(cx.entity()));
    match shell.devices.device_tab {
        DeviceTab::Inputs | DeviceTab::Outputs => {
            list = physical_device_list(shell, cx, list);
        }
        DeviceTab::Clock => {
            list = list.child(heading(t!("Active audio clocks")));
            let views = crate::ui::presentation::native_timing_views(snapshot);
            if views.processing.is_none() && views.streams.is_empty() {
                list = list.child(empty_state(
                    "clock-empty",
                    ActionIcon::Clock.path(),
                    None,
                    t!("No active native timing. Start audio to inspect the actual stream clocks."),
                ));
            } else {
                if let Some((key, value)) = views.processing {
                    list = list.child(
                        CardShell::stack()
                            .id("clock-processing")
                            .gap(px(theme::SPACE_2))
                            .child(SectionTitle::group(key))
                            .child(mono_caption(value)),
                    );
                }
                for view in views.streams {
                    list = list.child(
                        CardShell::stack()
                            .id(SharedString::from(format!("clock-stream-{:?}", view.node)))
                            .gap(px(theme::SPACE_2))
                            .child(heading(view.device_title.clone()))
                            .child(caption(format!("{} / {}", view.node_label, view.role())))
                            .children(
                                view.rows
                                    .into_iter()
                                    .map(|(key, value)| detail_mono(&key, value)),
                            ),
                    );
                }
            }
        }
        DeviceTab::Exports => {}
    }
    list.gpui_test_observe()
}

/// The page's category tab: the shared quiet tab (the appbar navigation's
/// language at page scale) carries the 2px accent underline while active and
/// owns keyboard focus and Enter/Space activation, so the strip is one
/// accessible, keyboard-reachable tab list.
fn devices_tab(
    shell: &StudioShell,
    cx: &Context<StudioShell>,
    id: &'static str,
    title: impl Into<SharedString>,
    tab: DeviceTab,
) -> impl IntoElement {
    let active = shell.devices.device_tab == tab;
    let this = cx.entity();
    WorkspaceTab::new(id, title)
        .page()
        .active(active)
        .on_click(move |_, _, cx| {
            this.update(cx, |s, cx| {
                s.devices.device_tab = tab;
                s.devices.selected_device = None;
                cx.notify();
            })
        })
}

/// A plain caption line for non-numeric metadata (a card's direction /
/// channel shape, a clock group's node / role) in the `Label` role and the
/// muted ink — mono stays reserved for numeric readouts.
pub(super) fn caption(text: impl Into<SharedString>) -> Div {
    div()
        .text_role(theme::TextRole::Label)
        .text_color(theme::fg::SECONDARY)
        .child(text.into())
}

/// A technical metric line: the mono readout face in the muted color. Stream
/// parameter summaries and clock values live here — numbers that update
/// live, so the mono face keeps them from drifting sideways.
pub(super) fn mono_caption(text: impl Into<SharedString>) -> Div {
    div()
        .text_role(theme::TextRole::MetricSm)
        .text_color(theme::fg::SECONDARY)
        .child(text.into())
}

/// The read-only user rows shared by the device inspector and the virtual
/// device card (design 23 §3.3/§3.4): who the candidate graph routes through
/// `device`, with the engine's live stream facts under each running user and
/// a jump to the node. The empty case stays with the caller — the two
/// surfaces word it differently and the tests anchor their ids. `ids` maps a
/// user node to its `(row id, reveal button id)`.
pub(super) fn user_rows(
    snapshot: &crate::service::AppSnapshot,
    device: &DeviceKey,
    ids: impl Fn(moiren_core::graph::NodeId) -> (SharedString, SharedString),
    cx: &Context<StudioShell>,
) -> Vec<AnyElement> {
    let users = monitor::device_users(snapshot, device);
    let timing = crate::ui::presentation::native_timing_views(snapshot);
    let mut rows = Vec::new();
    for user in &users {
        let node = user.node;
        let (row_id, reveal_id) = ids(node);
        let state_text = match user.state {
            monitor::UserState::Running => t!("Running").to_string(),
            monitor::UserState::NotRunning => {
                if snapshot.phase == SessionPhase::Running {
                    t!("Waiting to take effect").to_string()
                } else {
                    t!("Not running").to_string()
                }
            }
            monitor::UserState::Detached => {
                t!("Binding changed; the old stream is still running").to_string()
            }
        };
        let this = cx.entity();
        rows.push(
            div()
                .id(row_id)
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(theme::SPACE_2))
                .child(label(user.label.clone()).min_w_0().truncate())
                .child(if user.state == monitor::UserState::Running {
                    badge(state_text, theme::status::SUCCESS).into_any_element()
                } else {
                    div()
                        .text_role(theme::TextRole::Label)
                        .text_color(if user.state == monitor::UserState::Detached {
                            theme::state::PENDING
                        } else {
                            theme::fg::SECONDARY
                        })
                        .child(state_text)
                        .into_any_element()
                })
                .child(
                    button(reveal_id, t!("Locate in graph")).on_click(move |_, _, cx| {
                        this.update(cx, |shell, cx| shell.reveal_node(node, cx));
                    }),
                )
                .gpui_test_observe()
                .into_any_element(),
        );
        // The engine's live facts under a running user, mono so the frame
        // counters hold their width while they tick.
        for view in timing
            .streams
            .iter()
            .filter(|view| view.node == node && user.state == monitor::UserState::Running)
        {
            for (key, value) in &view.rows {
                rows.push(detail_mono(key, value.clone()).into_any_element());
            }
        }
    }
    rows
}

/// The input/output tabs: physical device rows, each answering what it is,
/// how it is configured, and who is using it (design 23 §2/§3.2). The row
/// itself is the only interaction — it opens the device's detail view.
fn physical_device_list(
    shell: &StudioShell,
    cx: &Context<StudioShell>,
    list: Stateful<Div>,
) -> Stateful<Div> {
    let state = shell.state.read(cx);
    let snapshot = &state.snapshot;
    let catalog = &snapshot.catalog;
    let input = shell.devices.device_tab == DeviceTab::Inputs;
    let mut rows = if input {
        input_rows(catalog)
    } else {
        output_rows(catalog)
    };
    let available = rows.len();
    // The saved request enumerates the offline rows and the Override badge:
    // the draft only ever adds its own unsaved marker, never a saved fact.
    let saved = if input {
        &snapshot.audio_settings.input_overrides
    } else {
        &snapshot.audio_settings.output_overrides
    };
    for id in saved.keys() {
        if !is_virtual_endpoint(catalog, id) && !rows.iter().any(|row| &row.endpoint_id == id) {
            rows.push(DeviceRow {
                endpoint_id: id.clone(),
                name: t!("Unavailable device (saved override)").into(),
            });
        }
    }
    let mut list = list;
    if rows.is_empty() {
        return list.child(empty_state(
            "device-list-empty",
            ActionIcon::Devices.path(),
            Some(t!("No devices available").into()),
            t!("Connect or enable a Windows audio device, or install an ASIO driver."),
        ));
    }
    let timing = crate::ui::presentation::native_timing_views(snapshot);
    for (index, row) in rows.iter().enumerate() {
        let present = index < available;
        let backend = physical_device_backend(&row.endpoint_id);
        let inspected = shell.devices.selected_device.as_ref() == Some(&row.endpoint_id);
        let default_id = if input {
            &catalog.default_input_endpoint_id
        } else {
            &catalog.default_output_endpoint_id
        };
        let default = present
            && backend == AudioBackend::Wasapi
            && default_id.as_ref() == Some(&row.endpoint_id);
        let device = DeviceKey::Physical {
            endpoint_id: row.endpoint_id.clone(),
            input,
        };
        let users = monitor::device_users(snapshot, &device);
        let live = users
            .iter()
            .filter(|user| user.state != monitor::UserState::NotRunning)
            .count();
        let bound_idle = users.len() - live;
        let saved_request = if input {
            snapshot.audio_settings.effective_input(&row.endpoint_id)
        } else {
            snapshot.audio_settings.effective_output(&row.endpoint_id)
        };
        let summary = timing
            .streams
            .iter()
            .find(|view| {
                users.iter().any(|user| {
                    user.node == view.node && user.state != monitor::UserState::NotRunning
                })
            })
            .map(|view| view.summary.clone())
            .unwrap_or_else(|| settings::stream_summary(backend, saved_request));
        let saved_override = saved.contains_key(&row.endpoint_id);
        // The draft's pending change is its own marker; the badges above it
        // stay facts about the saved request.
        let unsaved = overrides::draft_changes_device(
            &shell.settings.editor.device.audio,
            &snapshot.audio_settings,
            &row.endpoint_id,
            input,
        );
        let this = cx.entity();
        let id = row.endpoint_id.clone();
        let backend_title = t!(backend.title()).into_owned();
        let click_id = id.clone();
        list = list.child(
            div()
                .id(SharedString::from(format!("device-row-{id}")))
                .w_full()
                .bg(theme::surface::PANEL)
                .rounded(px(theme::RADIUS_MD))
                .cursor_pointer()
                .hover(|style| style.bg(theme::surface::RAISED))
                // Design 23 §3.2/R2: opening the detail view is the row's
                // only interaction. Routing and run state live on the
                // graph, never here.
                .on_click(move |_, _, cx| {
                    this.update(cx, |shell, cx| shell.inspect_device(click_id.clone(), cx))
                })
                .child(
                    CardShell::stack()
                        .bg(theme::surface::TRANSPARENT)
                        .gap(px(theme::SPACE_1_5))
                        .py(px(theme::SPACE_3))
                        .when(!present && !inspected, |card| {
                            card.border_color(theme::state::UNAVAILABLE)
                        })
                        .when(inspected, |card| card.border_color(theme::border::FOCUS))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(theme::SPACE_2))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        // Design 21 §2: Windows device names are
                                        // unbounded user text — one line, ellipsized.
                                        .child(heading(row.name.clone()).min_w_0().truncate()),
                                )
                                // Status facts first (what the device is doing),
                                // config identity after (how it is set up); the
                                // group hugs the row's right edge.
                                .child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .flex_none()
                                        .items_center()
                                        .justify_end()
                                        .gap(px(theme::SPACE_1_5))
                                        .when(!present, |v| {
                                            v.child(badge(t!("Unavailable"), theme::fg::MUTED))
                                        })
                                        .when(live > 0, |v| {
                                            v.child(badge(
                                                t!("In use ×%{count}", count = live),
                                                theme::status::SUCCESS,
                                            ))
                                        })
                                        .when(bound_idle > 0, |v| {
                                            v.child(badge(
                                                t!("Bound ×%{count}", count = bound_idle),
                                                theme::fg::SECONDARY,
                                            ))
                                        })
                                        .when(default, |v| {
                                            v.child(badge(t!("Default"), theme::fg::SECONDARY))
                                        })
                                        .when(saved_override, |v| {
                                            v.child(
                                                div()
                                                    .id(SharedString::from(format!(
                                                        "device-saved-override-{id}"
                                                    )))
                                                    .aria_label(t!("Override"))
                                                    .child(badge(
                                                        t!("Override"),
                                                        theme::border::FOCUS,
                                                    ))
                                                    .gpui_test_observe(),
                                            )
                                        })
                                        // A draft edit adds an explicit unsaved marker
                                        // instead of relabeling the saved Override.
                                        .when(unsaved, |v| {
                                            v.child(
                                                div()
                                                    .id(SharedString::from(format!(
                                                        "device-unsaved-{id}"
                                                    )))
                                                    .aria_label(t!("Unsaved edit"))
                                                    .child(badge(
                                                        t!("Unsaved edit"),
                                                        theme::state::PENDING,
                                                    ))
                                                    .gpui_test_observe(),
                                            )
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(theme::SPACE_2))
                                .child(
                                    div()
                                        .id(SharedString::from(format!("device-backend-{id}")))
                                        .aria_label(backend_title.clone())
                                        .child(badge(backend_title, theme::fg::SECONDARY))
                                        .gpui_test_observe(),
                                )
                                .child(mono_caption(summary)),
                        ),
                )
                .gpui_test_observe(),
        );
    }
    list
}

/// The devices page's inspector: the selected device's configuration and
/// monitoring (design 23 §3.3), or one orienting sentence per tab when no
/// device is selected.
pub(crate) fn inspector(shell: &StudioShell, cx: &Context<StudioShell>) -> AnyElement {
    if matches!(
        shell.devices.device_tab,
        DeviceTab::Inputs | DeviceTab::Outputs
    ) {
        if shell.devices.selected_device.is_some() {
            return div()
                .id("device-override-host")
                .flex()
                .flex_none()
                .w_full()
                .h_full()
                .child(overrides::inspector(shell, cx))
                .into_any_element();
        }
        return inspector_hint(
            shell,
            ActionIcon::Devices.path(),
            t!("Select a device to view its configuration and monitoring."),
            cx,
        );
    }
    let (icon, sentence) = match shell.devices.device_tab {
        DeviceTab::Exports => (
            ActionIcon::Devices.path(),
            t!("Create and configure virtual devices here. Bind them on Graph input/output nodes."),
        ),
        _ => (
            ActionIcon::Clock.path(),
            t!("The clock overview groups every live stream by device. Start audio to see it."),
        ),
    };
    inspector_hint(shell, icon, sentence, cx)
}

fn inspector_hint(
    shell: &StudioShell,
    icon: &'static str,
    sentence: Cow<'static, str>,
    cx: &App,
) -> AnyElement {
    panel_host(
        panel("device-inspector", &shell.inspector.read(cx).scroll)
            .child(inspector_caption(t!("Devices")))
            .child(empty_state("device-inspector-empty", icon, None, sentence))
            .gpui_test_observe(),
    )
    .into_any_element()
}

#[cfg(test)]
mod tests;
