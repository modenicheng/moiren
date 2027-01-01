use moiren_i18n::t;

use super::*;
use crate::service::AudioLatencyProfile;
use crate::ui::shell::panel::{CachedPanel, PanelHost, PublishRef};
use crate::ui::shell::preferences::PreferenceMessage;
use crate::ui::widgets::layout::{CardShell, NoticeBlock, ReadingColumn, SectionTitle};
use crate::ui::widgets::overlay_scrollbar::{notify_owner, overlay_scrollbar};
use controls::*;
use gpui_kit::base::FocusTrapElement;
use gpui_kit::base::ScrollbarAxis;
use moiren_engine::audio_config::{
    AudioBackend, AudioSettings, ProcessingPrecision, SAMPLE_RATES, StreamSettings,
};
use moiren_engine::node::DeviceMode;

mod buffer;
mod fields;
mod licenses;
mod menu;
mod model;
#[cfg(test)]
mod model_tests;
mod open_failures;
mod persistence;
mod plugins;
mod transaction;
use fields::{choices, rate_title, row_with_note, rows, segmented, select_trigger};
// `row` rides the pub(crate) re-export below: the devices page's creation
// card speaks the same row language.
pub(crate) use fields::{footer, row, stream_editor};
pub(crate) use licenses::LicenseSettingsState;
use menu::ValueField;
#[cfg(all(test, feature = "gpui-test"))]
pub(crate) use menu::ValueField as TestValueField;
pub(crate) use menu::{ValueMenu, menu_overlay};
#[cfg(all(test, feature = "gpui-test"))]
pub(crate) use model::DraftFeedback;
pub(crate) use model::{
    Direction, Draft, Editor, Section, SettingsEditor, StreamTarget, device_stream_mut,
};
pub(crate) use open_failures::open_failure_panel;
pub(crate) use plugins::PluginSettingsState;

/// The settings workspace: rebuilt only when the published snapshot
/// (diagnostics), the active section, the audio draft, or one of the
/// immediately-applied preferences changed. The open value menu
/// ([`ValueMenu`]) is deliberately not part of the key — it never changes
/// what the page itself renders.
pub(crate) struct SettingsPanel;

#[derive(PartialEq)]
pub(crate) struct SettingsKey {
    snapshot: PublishRef<crate::service::AppSnapshot>,
    section: Section,
    global: Draft,
    /// The page body scrolls inside the cached splice, whose paint bakes
    /// coordinates: the offset rides the key or a scroll freezes.
    scroll: Pixels,
    meters: crate::project::MeterDisplayPreferences,
    restore_last_project: bool,
    pending_request: bool,
    saving_audio: bool,
    project_message: Option<project::ProjectMessage>,
    preferences_message: Option<PreferenceMessage>,
    plugins: Option<plugins::PluginSettingsKey>,
    /// The licenses card's open document and viewer offset; Diagnostics only.
    licenses: Option<licenses::LicenseSettingsKey>,
}

pub(crate) type SettingsPanelHost = PanelHost<SettingsPanel>;

impl CachedPanel for SettingsPanel {
    type Owner = StudioShell;
    type Key = SettingsKey;

    fn key(&self, shell: &Self::Owner, cx: &App) -> Self::Key {
        let settings = &shell.settings.editor;
        let state = shell.state.read(cx);
        Self::Key {
            snapshot: PublishRef::new(std::sync::Arc::clone(&state.snapshot)),
            section: settings.section,
            global: settings.global.clone(),
            meters: shell.preferences.values.meters,
            restore_last_project: shell.preferences.values.restore_last_project,
            pending_request: state.pending_request,
            saving_audio: settings.busy(),
            project_message: shell.project_io.message.clone(),
            preferences_message: shell.preferences.message.clone(),
            scroll: page_scroll(shell).offset().y,
            plugins: (settings.section == Section::Plugins).then(|| plugins::key(shell, cx)),
            licenses: (settings.section == Section::Diagnostics).then(|| licenses::key(shell)),
        }
    }

    fn render(
        &self,
        shell: &mut Self::Owner,
        window: &mut Window,
        cx: &mut Context<Self::Owner>,
    ) -> AnyElement {
        page(shell, window, cx)
    }

    fn observe_nested(
        &self,
        owner: &Entity<Self::Owner>,
        cx: &mut Context<PanelHost<Self>>,
    ) -> Vec<Subscription> {
        let section = owner.read(cx).settings.editor.section;
        match section {
            Section::Audio => owner
                .read(cx)
                .settings
                .editor
                .buffer_inputs
                .globals()
                .iter()
                .map(|input| cx.observe(input, |host, _, cx| host.notify_nested(cx)))
                .collect(),
            Section::Plugins => vec![plugins::observe_search(owner, cx)],
            _ => Vec::new(),
        }
    }
}

/// The settings page's cached splice; mounted in place of the workspace
/// while the shell's view is [`WorkspaceView::Settings`].
/// The Settings page's shell-owned state (design 20 §4): the draft editor,
/// the open value menu, the page's scroll container, and the cached
/// SettingsPanel host. Which view is shown lives on the shell's
/// presentation (`WorkspaceView`).
pub(crate) struct SettingsPageState {
    pub(crate) editor: SettingsEditor,
    pub(crate) menu: Option<ValueMenu>,
    pub(crate) scroll: ScrollHandle,
    pub(crate) plugins: PluginSettingsState,
    /// The Diagnostics licenses card's open document and viewer scroll.
    pub(crate) licenses: LicenseSettingsState,
    pub(crate) panel: Entity<SettingsPanelHost>,
}

fn page_scroll(shell: &StudioShell) -> &ScrollHandle {
    if shell.settings.editor.section == Section::Plugins {
        &shell.settings.plugins.page_scroll
    } else {
        &shell.settings.scroll
    }
}

/// Fixed width of the Settings left navigation rail.
const SETTINGS_RAIL_WIDTH: f32 = 196.;

pub(crate) fn mount(shell: &StudioShell, _window: &Window) -> AnyElement {
    let section = shell.settings.editor.section;
    let scroll = page_scroll(shell);
    let pane = scroll.bounds();
    // Hoist the page and embedded-list overlay scrollbars out of the cached
    // `SettingsPanel` splice so their hover and drag hitboxes stay live.
    let mut overlays = div()
        .absolute()
        .top_0()
        .bottom_0()
        .right_0()
        .left(px(SETTINGS_RAIL_WIDTH))
        .overflow_hidden()
        .child(overlay_scrollbar(
            scroll,
            "scrollbar-settings-scroll",
            ScrollbarAxis::Vertical,
        ));
    if section == Section::Diagnostics && shell.settings.licenses.open.is_some() {
        let licenses_scroll = shell.settings.licenses.scroll();
        if let Some(overlay) =
            sub_scroll_overlay(pane, &licenses_scroll, "scrollbar-settings-licenses")
        {
            overlays = overlays.child(overlay);
        }
    }
    if section == Section::Plugins && shell.settings.plugins.library_list_mounted.get() {
        let library_scroll = shell.settings.plugins.library_scroll();
        if let Some(overlay) =
            sub_scroll_overlay(pane, &library_scroll, "scrollbar-settings-plugins-library")
        {
            overlays = overlays.child(overlay);
        }
    }
    // The cached wrapper is laid out as a root; it fills the workspace row
    // exactly the way the pages it replaces do.
    div()
        .relative()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .child(
            shell
                .settings
                .panel
                .clone()
                .cached(StyleRefinement::default().size_full()),
        )
        .child(overlays)
        .into_any_element()
}

fn sub_scroll_overlay(
    pane: Bounds<Pixels>,
    handle: &ScrollHandle,
    id: &'static str,
) -> Option<AnyElement> {
    let sub = handle.bounds();
    if pane.size.width <= px(0.)
        || pane.size.height <= px(0.)
        || sub.size.width <= px(0.)
        || sub.size.height <= px(0.)
    {
        return None;
    }
    Some(
        div()
            .absolute()
            .left(sub.left() - pane.left())
            .top(sub.top() - pane.top())
            .w(sub.size.width)
            .h(sub.size.height)
            .child(overlay_scrollbar(handle, id, ScrollbarAxis::Vertical))
            .into_any_element(),
    )
}

pub(crate) fn page(shell: &StudioShell, _window: &Window, cx: &Context<StudioShell>) -> AnyElement {
    let this = cx.entity();
    let escape = this.clone();
    let close = this.clone();
    let mut nav = div()
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_0_5))
        .px(px(theme::SPACE_2))
        .pt(px(theme::SPACE_1));
    for (id, icon, title, section) in [
        (
            "settings-nav-audio",
            ActionIcon::Wave,
            t!("Audio"),
            Section::Audio,
        ),
        (
            "settings-nav-interface",
            ActionIcon::Sliders,
            t!("Interface"),
            Section::Interface,
        ),
        (
            "settings-nav-plugins",
            ActionIcon::Plug,
            t!("Plugins"),
            Section::Plugins,
        ),
        (
            "settings-nav-diagnostics",
            ActionIcon::ListDetails,
            t!("Diagnostics"),
            Section::Diagnostics,
        ),
    ] {
        let this = this.clone();
        let selected = shell.settings.editor.section == section;
        nav = nav.child(
            div()
                .id(SharedString::from(format!("{id}-row")))
                .relative()
                .child(
                    button(id, title)
                        .icon(icon)
                        .full_width()
                        .justify_start()
                        .quiet_choice(selected)
                        .on_click(move |_, _, cx| {
                            this.update(cx, |shell, cx| {
                                shell.settings.editor.section = section;
                                shell.settings.menu = None;
                                cx.notify();
                            })
                        }),
                )
                .when(selected, |row| {
                    row.child(
                        div()
                            .absolute()
                            .left(px(0.))
                            .top(px(6.))
                            .bottom(px(6.))
                            .w(px(theme::ACCENT_BAR_W))
                            .rounded(px(1.))
                            .bg(theme::border::FOCUS),
                    )
                }),
        );
    }
    let content = match shell.settings.editor.section {
        Section::Audio => audio(shell, cx).into_any_element(),
        Section::Interface => interface(shell, cx).into_any_element(),
        Section::Plugins => plugins::page(shell, cx).into_any_element(),
        Section::Diagnostics => diagnostics(shell, cx).into_any_element(),
    };
    let scroll = page_scroll(shell);
    div()
        .id("settings-page")
        .size_full()
        .flex()
        .min_h_0()
        .bg(theme::surface::CANVAS)
        .gpui_test_observe()
        // The focus trap owns the element it wraps (the id above stays the
        // observable page root), so keyboard dispatch keeps living here —
        // the workspace underneath is unmounted while settings are open.
        .child(
            div()
                .size_full()
                .flex()
                .min_h_0()
                .track_focus(&shell.settings.editor.focus)
                .on_key_down(move |event, window, cx| {
                    if event.keystroke.key == "escape" {
                        escape.update(cx, |shell, cx| {
                            // Escape peels one layer: an open value menu
                            // first, the page itself second.
                            if shell.settings.menu.take().is_none() {
                                shell.close_settings(window, cx);
                            } else {
                                cx.notify();
                            }
                        });
                        cx.stop_propagation();
                    }
                    // Focused inputs still need GPUI's text/IME fallback.
                })
                .focus_trap("settings-focus-trap", &shell.settings.editor.focus)
                .child(
                    div()
                        .id("settings-rail")
                        .flex_none()
                        .w(px(SETTINGS_RAIL_WIDTH))
                        .h_full()
                        .flex()
                        .flex_col()
                        .gap(px(theme::SPACE_3))
                        .border_r_1()
                        .border_color(theme::border::DEFAULT)
                        .bg(theme::surface::CANVAS)
                        .p(px(theme::SPACE_2))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .px(px(theme::SPACE_1))
                                .child(heading(t!("Settings")))
                                .child(
                                    IconButton::new(
                                        "close-settings",
                                        t!("Close"),
                                        ActionIcon::Close,
                                    )
                                    .on_click(
                                        move |_, window, cx| {
                                            close.update(cx, |shell, cx| {
                                                shell.close_settings(window, cx)
                                            })
                                        },
                                    ),
                                ),
                        )
                        .child(nav),
                )
                .child(
                    div().flex_1().min_w_0().min_h_0().flex().flex_col().child(
                        // The overlay scrollbar is hoisted onto `settings::mount`
                        // so its hover and drag hitboxes stay live outside the
                        // cached `SettingsPanel`.
                        div()
                            .id("settings-scroll")
                            .w_full()
                            .h_full()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .track_scroll(scroll)
                            .restrict_scroll_to_axis()
                            .overflow_y_scroll()
                            .on_scroll_wheel(notify_owner(this.clone()))
                            .px(px(theme::SPACE_4))
                            .py(px(theme::SPACE_6))
                            // A fixed reading measure, centered: on wide
                            // windows the section content holds together
                            // as one block instead of rows drifting
                            // apart across the workspace.
                            .child(
                                ReadingColumn::new()
                                    .gap(px(theme::SPACE_4))
                                    .child(content)
                                    // The page's actions are the last
                                    // block of the scrolled column, not
                                    // a bar pinned over it — scrolled
                                    // cards used to show through the
                                    // bar's transparent fill.
                                    .when(
                                        shell.settings.editor.section == Section::Audio,
                                        |column| {
                                            column.child(fields::actions(shell, Editor::Global, cx))
                                        },
                                    ),
                            )
                            .gpui_test_observe(),
                    ),
                )
                .into_any_element(),
        )
        .into_any_element()
}

/// A titled settings group: the reading unit of the page. The kit's group
/// card (the panel surface, one hairline edge, `px16 pt12 pb4 gap10`) under
/// a group-level section title; rows go inside via [`rows`], and the card
/// bounds their measure on wide windows. The Devices page's cards are the
/// same two kit shells, so the pages no longer carry a card helper each.
/// Returned as the shell itself, so a caller can still refine it (`.pb`).
fn group(title: impl Into<SharedString>, body: impl IntoElement) -> CardShell {
    CardShell::group()
        .child(SectionTitle::group(title))
        .child(body)
}

fn audio(shell: &StudioShell, cx: &Context<StudioShell>) -> Div {
    let draft = &shell.settings.editor.global;
    let config = &draft.audio;
    let overrides_this = cx.entity();
    div()
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_4))
        .child(heading(t!("Audio")))
        .children(open_failures::audio_apply_feedback(&shell.state.read(cx).snapshot))
        .child(group(
            t!("Processing"),
            rows([
            row_with_note(
                &t!("Bind Windows default devices at startup"),
                t!("Only applies when starting without a restored project. Explicit device bindings are unchanged.").into_owned(),
                choices(
                    shell,
                    Editor::Global,
                    "audio-backend",
                    config.backend,
                    [
                        (AudioBackend::Wasapi, t!("Enable").into()),
                        (AudioBackend::Asio, t!("Disable").into()),
                    ],
                    |draft, value| draft.audio.backend = value,
                    cx,
                ),
            ),
            row(
                &t!("Processing sample rate"),
                choices(
                    shell,
                    Editor::Global,
                    "processing-rate",
                    config.processing.sample_rate,
                    SAMPLE_RATES.map(|rate| (rate, rate_title(rate))),
                    |draft, value| draft.audio.processing.sample_rate = value,
                    cx,
                ),
            ),
            row(
                &t!("Processing precision"),
                choices(
                    shell,
                    Editor::Global,
                    "processing-precision",
                    config.processing.precision,
                    ProcessingPrecision::ALL.map(|value| (value, t!(value.title()).into())),
                    |draft, value| draft.audio.processing.precision = value,
                    cx,
                ),
            ),
            row_with_note(
                &t!("Processing block"),
                t!("Buffers are requests; the active session reports the actual periods in Diagnostics.").into_owned(),
                select_trigger(
                    shell,
                    Editor::Global,
                    "processing-buffer",
                    StreamTarget {
                        direction: Direction::Input,
                        device: None,
                    },
                    ValueField::ProcessingBlock,
                    fields::buffer_title(
                        config.processing.block_frames,
                        config.processing.sample_rate,
                    ),
                    cx,
                ),
            ),
            ]),
        ))
        .child(
            CardShell::stack().child(
                div()
                    .flex()
                    .gap(px(theme::SPACE_6))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(theme::SPACE_3))
                            .child(SectionTitle::group(t!("Input defaults")))
                            .child(stream_editor(
                                shell,
                                Editor::Global,
                                Direction::Input,
                                None,
                                cx,
                            )),
                    )
                    .child(div().w(px(theme::HAIRLINE_W)).bg(theme::border::HAIRLINE))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(theme::SPACE_3))
                            .child(SectionTitle::group(t!("Output defaults")))
                            .child(stream_editor(
                                shell,
                                Editor::Global,
                                Direction::Output,
                                None,
                                cx,
                            )),
                    ),
            ),
        )
        .child(group(
            t!("Device buffer policy"),
            div()
                .flex()
                .flex_col()
                .gap(px(theme::SPACE_2))
                .child(choices(
                    shell,
                    Editor::Global,
                    "latency",
                    shell.settings.editor.global.profile,
                    [
                        AudioLatencyProfile::Compatible,
                        AudioLatencyProfile::Balanced,
                        AudioLatencyProfile::Low,
                    ]
                    .map(|profile| (profile, t!(profile.title()).into())),
                    |draft, profile| draft.profile = profile,
                    cx,
                ))
                .child(label(t!(shell.settings.editor.global.profile.description())))
                .child(div().h(px(theme::HAIRLINE_W)).bg(theme::border::HAIRLINE))
                .child(row(
                    &t!("Device overrides"),
                    div()
                        .flex()
                        .items_center()
                        .gap(px(theme::SPACE_3))
                        .child(label(t!(
                            "%{input_count} input / %{output_count} output",
                            input_count = config.input_overrides.len(),
                            output_count = config.output_overrides.len()
                        )))
                        .child(
                            button("settings-overrides-devices", t!("Configure in Devices"))
                                .on_click(move |_, _, cx| {
                                    overrides_this.update(cx, |shell, cx| {
                                        shell.set_page(Page::Devices, cx)
                                    })
                                }),
                        ),
                )),
        ))
}

fn interface(shell: &StudioShell, cx: &Context<StudioShell>) -> Div {
    let this = cx.entity();
    let meters = shell.preferences.values.meters;
    div()
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_4))
        .child(heading(t!("Interface")))
        .child(group(
            t!("General"),
            rows([
                row(
                    &t!("Language"),
                    segmented(
                        shell,
                        "language",
                        shell.preferences.values.language,
                        crate::i18n::UiLanguage::ALL
                            .map(|language| (language, language.title().to_owned())),
                        |shell, language, window, cx| shell.set_language(language, window, cx),
                        cx,
                    ),
                ),
                row(
                    &t!("Restore last project at launch"),
                    component::switch::Switch::new("settings-restore-project")
                        .checked(shell.preferences.values.restore_last_project)
                        .on_click({
                            let this = this.clone();
                            move |checked, _, cx| {
                                this.update(cx, |shell, cx| {
                                    shell.set_restore_last_project(*checked, cx);
                                })
                            }
                        }),
                ),
            ]),
        ))
        .child(group(
            t!("Meters"),
            rows([
                row(
                    &t!("Peak fall-off"),
                    segmented(
                        shell,
                        "meter-falloff",
                        meters.falloff,
                        crate::project::MeterFalloff::ALL
                            .map(|falloff| (falloff, format!("{} dB/s", falloff.db_per_second()))),
                        |shell, falloff, _, cx| shell.set_meter_falloff(falloff, cx),
                        cx,
                    ),
                ),
                row(
                    &t!("Peak hold"),
                    segmented(
                        shell,
                        "peak-hold",
                        meters.peak_hold,
                        crate::project::PeakHold::ALL.map(|hold| (hold, peak_hold_title(hold))),
                        |shell, hold, _, cx| shell.set_peak_hold(hold, cx),
                        cx,
                    ),
                ),
            ]),
        ))
}

fn peak_hold_title(hold: crate::project::PeakHold) -> String {
    if hold == crate::project::PeakHold::Off {
        t!("Off").into_owned()
    } else {
        format!("{} s", hold.duration().as_secs_f32())
    }
}

/// The diagnostics card's native timing rows: the processing parameters
/// once, then one group per live stream titled by device · node · role.
fn native_timing_card_rows(snapshot: &crate::service::AppSnapshot) -> Vec<Div> {
    let views = crate::ui::presentation::native_timing_views(snapshot);
    let mut items = Vec::new();
    if let Some((key, value)) = views.processing {
        items.push(detail(&key, value));
    }
    for view in &views.streams {
        items.push(label(format!(
            "{} · {} · {}",
            view.device_title,
            view.node_label,
            view.role()
        )));
        items.extend(
            view.rows
                .iter()
                .map(|(key, value)| detail(key, value.clone())),
        );
    }
    if items.is_empty() {
        items.push(detail(&t!("Actual native timing"), "—"));
    }
    items
}

fn diagnostics(shell: &StudioShell, cx: &Context<StudioShell>) -> Div {
    let state = shell.state.read(cx);
    let snapshot = &state.snapshot;
    let requested = &snapshot.audio_settings;
    let running = snapshot.phase == SessionPhase::Running;
    // The control-feedback, project-message and preferences-message rows
    // change with no publish behind them (a dispatch in flight, a quiet save
    // finishing), so all three ride the SettingsKey. Their sentences also
    // travel as aria labels on observed rows — the cache tests' paint
    // witness, the export help row's precedent.
    let feedback = crate::ui::presentation::control_feedback(snapshot, state.pending_request);
    let requested_column = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(label(t!("Requested")))
        .child(detail(&t!("Processing"), processing_summary(requested)))
        .child(detail(
            &t!("Input defaults"),
            stream_summary(requested.backend, requested.input),
        ))
        .child(detail(
            &t!("Output defaults"),
            stream_summary(requested.backend, requested.output),
        ))
        .child(detail(
            &t!("Device buffer policy"),
            t!(snapshot.latency_profile.title()),
        ));
    let columns = match (running, snapshot.active_audio_settings.as_ref()) {
        (true, Some(active)) => div()
            .flex()
            // 28 px: the wide column gap of the Requested | Active
            // comparison around its hairline divider, off the spacing grid.
            .gap(px(28.))
            .child(requested_column)
            .child(div().w(px(theme::HAIRLINE_W)).bg(theme::border::HAIRLINE))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(label(t!("Active")))
                    .child(detail(&t!("Processing"), processing_summary(active)))
                    .child(detail(
                        &t!("Input defaults"),
                        stream_summary(active.backend, active.input),
                    ))
                    .child(detail(
                        &t!("Output defaults"),
                        stream_summary(active.backend, active.output),
                    ))
                    .when_some(snapshot.active_latency_profile, |column, profile| {
                        column.child(detail(&t!("Device buffer policy"), t!(profile.title())))
                    }),
            ),
        _ => requested_column,
    };
    div()
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_4))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(theme::SPACE_3))
                .child(heading(t!("Diagnostics")))
                .child(badge(
                    crate::ui::presentation::phase_text(snapshot),
                    if running {
                        theme::status::SUCCESS
                    } else {
                        theme::fg::SECONDARY
                    },
                )),
        )
        .child(CardShell::stack().child(columns))
        // The timing rows carry their own names, so the card stays untitled
        // rather than repeating one: the group shell without its title.
        .child(CardShell::group().child(rows(native_timing_card_rows(snapshot))))
        .child(group(
            t!("System"),
            div()
                .flex()
                .flex_col()
                .gap(px(theme::SPACE_2))
                .child(rows([detail(
                    &t!("Catalog"),
                    t!(
                        "%{inputs} inputs / %{outputs} outputs / %{asio} ASIO drivers",
                        inputs = snapshot.catalog.inputs.len(),
                        outputs = snapshot.catalog.outputs.len(),
                        asio = snapshot.catalog.asio_drivers.len()
                    ),
                )]))
                .child(
                    div()
                        .id("settings-control-feedback")
                        .aria_label(feedback.clone())
                        .child(label(feedback))
                        .gpui_test_observe(),
                )
                .when_some(snapshot.catalog.asio_error.clone(), |view, error| {
                    let text = t!("ASIO discovery failed: %{error}", error = error).to_string();
                    view.child(
                        div()
                            .id("settings-asio-error")
                            .aria_label(text.clone())
                            .child(NoticeBlock::danger().body(text))
                            .gpui_test_observe(),
                    )
                })
                .when_some(shell.project_io.message.clone(), |view, message| {
                    let text = project::message_text(&message);
                    view.child(
                        div()
                            .id("settings-project-message")
                            .aria_label(text.clone())
                            .child(label(text))
                            .gpui_test_observe(),
                    )
                })
                .when_some(shell.preferences.message.clone(), |view, message| {
                    let text = message.text();
                    view.child(
                        div()
                            .id("settings-preferences-message")
                            .aria_label(text.clone())
                            .child(label(text))
                            .gpui_test_observe(),
                    )
                }),
        ))
        // The license texts are embedded, so the card needs no disk access;
        // it stays collapsed until the user opens a document (see
        // `licenses`).
        .child(licenses::card(shell, cx))
        .child(
            div().self_start().child(
                button("quit-application", t!("Quit Moiren"))
                    .variant(ButtonVariant::Danger)
                    .on_click(|_, _, cx| cx.quit()),
            ),
        )
}

fn processing_summary(audio: &AudioSettings) -> String {
    t!(
        "%{rate} / %{precision} / %{frames} frames",
        rate = rate_title(audio.processing.sample_rate),
        precision = t!(audio.processing.precision.title()),
        frames = audio.processing.block_frames
    )
    .into_owned()
}

fn wasapi_encoding_summary(stream: StreamSettings) -> String {
    format!(
        "{} / {}",
        t!(stream.mode.title()),
        t!(stream.format.title())
    )
}

/// The stream defaults under the backend that will open them: requested
/// settings under the requested backend, active settings under the session's.
pub(crate) fn stream_summary(backend: AudioBackend, stream: StreamSettings) -> String {
    let encoding = match backend {
        AudioBackend::Asio => t!("Driver encoding").into_owned(),
        AudioBackend::Wasapi => wasapi_encoding_summary(stream),
    };
    stream_summary_with_encoding(stream, &encoding)
}

fn stream_summary_with_encoding(stream: StreamSettings, encoding: &str) -> String {
    format!(
        "{} / {} / {}",
        stream
            .sample_rate
            .map(rate_title)
            .unwrap_or_else(|| t!("Follow processing").into()),
        encoding,
        stream
            .buffer_frames
            .map(|frames| t!("%{frames} frames", frames = frames).into_owned())
            .unwrap_or_else(|| t!("Driver default").into())
    )
}

#[cfg(all(test, feature = "gpui-test"))]
mod tests;
