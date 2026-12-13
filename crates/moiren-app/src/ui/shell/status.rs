//! The status bar's interactive items and their hover-opened panels.
//!
//! Informational items have a quiet hover lift and panels that open above
//! the bar. The panels anchor in place inside their item (an absolute child
//! of the relative item, like the web prototype) instead of mounting at the
//! shell root behind an [`occluding_page`]: an occluding page would swallow
//! the bar's own hover, and the bar renders live every frame (it is not
//! `.cached()`-spliced, see `chrome::status_for_page`), so the open state
//! needs no key and no anchor-geometry plumbing.
//!
//! Open/close is a small state machine on [`chrome::ShellChrome`]: a cold
//! hover opens after an intent delay (so sweeping the bar toward the taskbar
//! does not flash panels), a second item switches at once, and leaving both
//! the anchor and the panel closes after a grace period long enough to cross
//! the gap between them. One panel is open at a time. The fork's Windows
//! platform never delivers a hover-clear when the pointer leaves the window
//! entirely, so [`sync`] watches `Window::is_window_hovered` and closes on
//! that transition — the bar sits on the window's bottom edge, the most
//! common exit path.
//!
//! [`occluding_page`]: crate::ui::widgets::occluding_page::occluding_page

use std::borrow::Cow;
use std::time::{Duration, Instant};

use moiren_i18n::t;

use super::*;
use crate::service::{AppSnapshot, PluginScanPhase};
use crate::ui::presentation::{self, plugins::scan_phase_text};
use controls::*;
use gpui_kit::base::{Button, Progress};

mod panels;

/// The bar items that own a panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StatusItem {
    Engine,
    Clock,
    Xrun,
    Perf,
    Format,
}

impl StatusItem {
    /// The bar button's element id.
    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::Engine => "statusbar-phase",
            Self::Clock => "statusbar-clock",
            Self::Xrun => "statusbar-xrun",
            Self::Perf => "statusbar-perf",
            Self::Format => "statusbar-format",
        }
    }

    /// The panel's element id.
    pub(crate) fn panel_id(self) -> &'static str {
        match self {
            Self::Engine => "status-panel-engine",
            Self::Clock => "status-panel-clock",
            Self::Xrun => "status-panel-xrun",
            Self::Perf => "status-panel-perf",
            Self::Format => "status-panel-format",
        }
    }

    /// The fade animation's element id, one per item so a switch replays it.
    fn fade_id(self) -> &'static str {
        match self {
            Self::Engine => "status-fade-engine",
            Self::Clock => "status-fade-clock",
            Self::Xrun => "status-fade-xrun",
            Self::Perf => "status-fade-perf",
            Self::Format => "status-fade-format",
        }
    }
}

/// A pending hover transition the timer will resolve.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StatusWait {
    Open(StatusItem),
    Close,
}

/// A cold hover must rest this long before its panel opens: crossing the
/// bar en route to the taskbar must not flash a panel at every item.
const OPEN_DELAY: Duration = Duration::from_millis(150);
/// Leaving both anchor and panel starts this countdown; crossing the
/// `POPOVER_ANCHOR_GAP` gap in between lands inside it.
const CLOSE_GRACE: Duration = Duration::from_millis(220);
/// The fade-in: quick enough to read as a response, slow enough to see.
const FADE_IN: Duration = Duration::from_millis(140);
/// The hover target's height inside the 28 px bar.
const ITEM_HEIGHT: f32 = 22.;
const DOT_SIZE: f32 = 8.;
const SCAN_TRACK_WIDTH: f32 = 44.;

/// Where the bar's rate, buffer, and format readings come from. The bar shows
/// one reading per item, so the reading must name its own fact: a measurement
/// of the running device, the request a running session applied, or the saved
/// request that only takes effect at the next start. Without the tag the same
/// digits silently change meaning as the session starts and stops.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ReadoutSource {
    /// The running device's observed stream.
    Measured,
    /// The running session's applied request, while no device stream is
    /// measured (a virtual-only graph, for example).
    Applied,
    /// The saved request; it takes effect at the next start.
    Requested,
}

impl ReadoutSource {
    /// The short visible tag after the reading.
    fn tag(self) -> Cow<'static, str> {
        match self {
            Self::Measured => t!("Measured"),
            Self::Applied => t!("Applied"),
            Self::Requested => t!("Requested"),
        }
    }

    /// The full explanation for the buffer item's tooltip and accessible
    /// label; the tag alone is deliberately terse.
    fn detail(self) -> String {
        match self {
            Self::Measured => t!("Measured from the running device").into_owned(),
            Self::Applied => {
                t!("Applied by the running session; no device stream is measured").into_owned()
            }
            Self::Requested => t!("Saved request; it applies at the next start").into_owned(),
        }
    }

    /// The reading with its visible tag and the full explanation, as the
    /// item's accessible label and tooltip. The tag leads, so assistive
    /// readers and hover text hear the same source the bar paints instead of
    /// a sentence that drops it.
    fn description(self, reading: &str) -> String {
        format!("{reading} — {}: {}", self.tag(), self.detail())
    }
}

/// Reconciles hover-open panels with the window's hovered flag: the first
/// render that observes the pointer gone closes the panel and drops the
/// pointer's resting facts with it. Re-entry always lands on a fresh
/// `on_hover`, which re-arms the open through the normal path — a re-entry
/// that never sends a mouse-move (title-bar activation) must not resurrect
/// the last item's panel. The latch keeps this transition-only, so headless
/// windows (never platform-hovered) leave their panels under the test
/// harness' synthetic mouse moves alone.
pub(crate) fn sync(shell: &mut StudioShell, window: &Window) {
    let hovered = window.is_window_hovered();
    if shell.chrome.status_window_hovered && !hovered {
        shell.status_disarm();
        shell.status_stop_perf_sampling();
        shell.chrome.status_popup = None;
        shell.chrome.status_hover_item = None;
        shell.chrome.status_hover_panel = false;
    }
    shell.chrome.status_window_hovered = hovered;
}

impl StudioShell {
    /// The pointer entered or left a bar item.
    pub(crate) fn status_item_hover(
        &mut self,
        item: StatusItem,
        hovered: bool,
        cx: &mut Context<Self>,
    ) {
        if hovered {
            self.chrome.status_hover_item = Some(item);
        } else if self.chrome.status_hover_item == Some(item) {
            self.chrome.status_hover_item = None;
        }
        self.status_hover_changed(cx);
    }

    /// The pointer entered or left the open panel itself.
    pub(crate) fn status_panel_hover(&mut self, hovered: bool, cx: &mut Context<Self>) {
        self.chrome.status_hover_panel = hovered;
        self.status_hover_changed(cx);
    }

    /// One arbitration for every hover transition, keyed on where the
    /// pointer rests — never on the transition itself. The deferred panel's
    /// listeners fire before the item's (later registration runs first in
    /// the bubble phase), so the enter and the leave of one pointer step can
    /// arrive in either order; only the resulting facts are stable.
    fn status_hover_changed(&mut self, cx: &mut Context<Self>) {
        let popup = self.chrome.status_popup;
        let wait = self.chrome.status_wait;
        match (
            self.chrome.status_hover_item,
            self.chrome.status_hover_panel,
        ) {
            (Some(item), _) if popup == Some(item) => self.status_disarm(),
            // Switching items while a panel is open: no intent delay, the
            // user is browsing the bar.
            (Some(item), _) if popup.is_some() => {
                self.status_disarm();
                self.status_open(item, cx);
            }
            (Some(item), _) => {
                if wait != Some(StatusWait::Open(item)) {
                    self.status_arm(StatusWait::Open(item), OPEN_DELAY, cx);
                }
            }
            (None, true) => self.status_disarm(),
            (None, false) if popup.is_some() => {
                if wait != Some(StatusWait::Close) {
                    self.status_arm(StatusWait::Close, CLOSE_GRACE, cx);
                }
            }
            // Neither rests under the pointer: a pending cold-open dies.
            (None, false) => self.status_disarm(),
        }
    }

    /// Clicking an item toggles its panel (touch has no hover to open it).
    pub(crate) fn status_toggle(&mut self, item: StatusItem, cx: &mut Context<Self>) {
        self.status_disarm();
        if self.chrome.status_popup == Some(item) {
            self.status_close(cx);
        } else {
            self.status_open(item, cx);
        }
    }

    /// A press landed outside every item and panel: close without grace.
    pub(crate) fn status_dismiss_outside(&mut self, cx: &mut Context<Self>) {
        if self.chrome.status_popup.is_some() {
            self.status_disarm();
            self.status_close(cx);
        }
    }

    pub(crate) fn status_close(&mut self, cx: &mut Context<Self>) {
        self.chrome.status_popup = None;
        self.chrome.status_hover_panel = false;
        self.status_stop_perf_sampling();
        cx.notify();
    }

    fn status_open(&mut self, item: StatusItem, cx: &mut Context<Self>) {
        self.chrome.status_popup = Some(item);
        self.chrome.status_hover_panel = false;
        if item == StatusItem::Perf {
            self.status_start_perf_sampling(cx);
        } else {
            self.status_stop_perf_sampling();
        }
        cx.notify();
    }

    fn status_arm(&mut self, wait: StatusWait, delay: Duration, cx: &mut Context<Self>) {
        self.chrome.status_wait = Some(wait);
        self.chrome.status_timer = Some(cx.spawn(async move |this, cx: &mut AsyncApp| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |shell, cx| shell.status_wait_fired(wait, cx));
        }));
    }

    fn status_wait_fired(&mut self, wait: StatusWait, cx: &mut Context<Self>) {
        self.chrome.status_wait = None;
        self.chrome.status_timer = None;
        match wait {
            StatusWait::Open(item) => self.status_open(item, cx),
            StatusWait::Close => self.status_close(cx),
        }
    }

    fn status_disarm(&mut self) {
        self.chrome.status_wait = None;
        self.chrome.status_timer = None;
    }

    /// Samples the per-thread table off the UI thread once a second while
    /// the performance panel is open. The first sample lands immediately so
    /// the rows appear at once, with no CPU shares until a second sample
    /// provides the delta. Never a per-frame poll: the task owns the 1 Hz
    /// cadence and dies with the panel (#38/#40).
    fn status_start_perf_sampling(&mut self, cx: &mut Context<Self>) {
        if self.chrome.perf_task.is_some() {
            return;
        }
        let cores = std::thread::available_parallelism()
            .map(|cores| cores.get() as f32)
            .unwrap_or(1.);
        self.chrome.perf_task = Some(cx.spawn(async move |this, cx: &mut AsyncApp| {
            loop {
                let threads = cx
                    .background_executor()
                    .spawn(async move { crate::system::sample_threads() })
                    .await;
                let open = this
                    .update(cx, |shell, cx| {
                        if shell.chrome.status_popup != Some(StatusItem::Perf) {
                            return false;
                        }
                        let now = Instant::now();
                        let rt = shell.state.read(cx).runtime.rt_counters();
                        let probes = crate::ui::monitoring::perf::ProbeRead {
                            service_wakes: crate::service::service_wakes(),
                            service_round_us: crate::service::service_round_us(),
                            shell_renders: shell.chrome.frames.shell_renders,
                            graph_frames: shell.chrome.frames.graph_frames,
                        };
                        shell.chrome.perf.ingest_threads(
                            threads,
                            moiren_engine::threads::snapshot(),
                            probes,
                            rt,
                            now,
                            cores,
                        );
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !open {
                    break;
                }
                cx.background_executor().timer(Duration::from_secs(1)).await;
            }
        }));
    }

    fn status_stop_perf_sampling(&mut self) {
        self.chrome.perf_task = None;
        self.chrome.perf.forget_threads();
    }
}

// --- Bar items -------------------------------------------------------------

/// One bar item: the hover/click anchor plus, while open, its panel.
fn anchor(
    shell: &StudioShell,
    cx: &Context<StudioShell>,
    item: StatusItem,
    text_color: Hsla,
    fill: Option<Hsla>,
    // The item's accessible label, when the visible children (an icon plus
    // a truncated name) do not read as one fact on their own.
    accessibility: Option<SharedString>,
    content: impl IntoIterator<Item = AnyElement>,
) -> AnyElement {
    let this = cx.entity();
    let open = shell.chrome.status_popup == Some(item);
    div()
        .relative()
        .flex()
        .flex_none()
        .h_full()
        .items_center()
        // Presses on the item or its panel stop here: the shell root's
        // outside-press listener only sees presses that landed elsewhere.
        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
        .child(
            div()
                .id(item.id())
                .flex()
                .items_center()
                .gap(px(theme::SPACE_1_5))
                .h(px(ITEM_HEIGHT))
                .px(px(theme::SPACE_2))
                .rounded(px(theme::RADIUS_SM))
                .text_size(px(theme::TEXT_SM))
                .text_color(text_color)
                .when_some(accessibility, |el, label| el.aria_label(label))
                .map(|el| match fill {
                    // The failed phase wears its fill at rest; hover only
                    // lifts it within the danger family.
                    Some(fill) => el
                        .bg(fill)
                        .hover(|style| style.bg(theme::controls::DANGER_HOVER)),
                    None => el
                        .hover(|style| style.bg(theme::SURFACE_4))
                        .when(open, |el| el.bg(theme::SURFACE_4)),
                })
                .cursor_pointer()
                .on_hover({
                    let this = this.clone();
                    move |hovered, _, cx| {
                        this.update(cx, |shell, cx| shell.status_item_hover(item, *hovered, cx))
                    }
                })
                .on_click(move |_, _, cx| {
                    this.update(cx, |shell, cx| shell.status_toggle(item, cx))
                })
                .children(content)
                .gpui_test_observe(),
        )
        .when(open, |bar| bar.child(panels::panel(shell, cx, item)))
        .into_any_element()
}

/// A small glyph for the bar items. A bare svg paints nothing without an
/// explicit color, so the caller always supplies one.
fn glyph(path: &'static str, color: Hsla) -> AnyElement {
    svg()
        .path(path)
        .flex_none()
        .size(px(theme::ICON_SM))
        .text_color(color)
        .into_any_element()
}

/// The phase item: run state text with the state marker, the engine panel
/// hanging off it. Running reads signal cyan as pure text, idle warning,
/// failed wears the danger fill, transitions stay faint behind a spinner.
pub(super) fn phase_item(shell: &StudioShell, cx: &Context<StudioShell>) -> AnyElement {
    let snapshot = &shell.state.read(cx).snapshot;
    let phase = snapshot.phase;
    let (text_color, fill) = match phase {
        SessionPhase::Running => (theme::SIGNAL_DEVICE, None),
        SessionPhase::Idle => (theme::WARNING, None),
        SessionPhase::Failed => (theme::controls::ON_ACCENT, Some(theme::DANGER)),
        _ => (theme::TEXT_FAINT, None),
    };
    let marker = match phase {
        SessionPhase::Starting | SessionPhase::Stopping => spinner(text_color),
        SessionPhase::Idle => div()
            .flex_none()
            .size(px(DOT_SIZE))
            .rounded_full()
            .border_1()
            .border_color(text_color)
            .into_any_element(),
        _ => div()
            .flex_none()
            .size(px(DOT_SIZE))
            .rounded_full()
            .bg(text_color)
            .into_any_element(),
    };
    let label = div()
        .whitespace_nowrap()
        .when(fill.is_some(), |el| el.font_weight(FontWeight::SEMIBOLD))
        .child(presentation::phase_text(snapshot))
        .into_any_element();
    anchor(
        shell,
        cx,
        StatusItem::Engine,
        text_color,
        fill,
        Some(presentation::phase_text(snapshot).into_owned().into()),
        [marker, label],
    )
}

/// The starting/stopping ring: the only animation on the bar, and only
/// while a phase transition is in flight. A perpetual running pulse would
/// own the frame pipeline for as long as audio runs — the idle-frame
/// discipline (#37/#40) forbids exactly that — so running wears a still dot.
fn spinner(color: Hsla) -> AnyElement {
    svg()
        .path("icons/loader-2.svg")
        .flex_none()
        .size(px(theme::ICON_SM))
        .text_color(color)
        .with_animation(
            "status-spinner",
            Animation::new(Duration::from_millis(800))
                .repeat()
                .with_max_fps(30.),
            |svg, delta| svg.with_transformation(Transformation::rotate(percentage(delta))),
        )
        .into_any_element()
}

impl StudioShell {
    pub(super) fn plugin_scan_focused(&self, window: &Window, cx: &App) -> bool {
        self.chrome.plugin_scan_focus.is_focused(window)
            && self.state.read(cx).snapshot.plugin_scan.phase != PluginScanPhase::Idle
    }
}

/// Global scan feedback and a shortcut to its existing controls in Settings.
pub(super) fn plugin_scan_item(
    shell: &StudioShell,
    cx: &Context<StudioShell>,
) -> Option<AnyElement> {
    let scan = &shell.state.read(cx).snapshot.plugin_scan;
    let phase = scan_phase_text(scan.phase)?;
    let destination = t!("Plugin settings").into_owned();
    let this = cx.entity();
    let progress = scan
        .progress
        .as_ref()
        .filter(|_| scan.phase == PluginScanPhase::Scanning);
    Some(
        Button::new("statusbar-plugin-scan")
            .track_focus(&shell.chrome.plugin_scan_focus)
            .tab_stop(!shell.presentation.workspace.is_settings())
            .accessibility_label(phase.clone())
            .aria_description(destination.clone())
            .flex_initial()
            .min_w_0()
            .justify_start()
            .gap(px(theme::SPACE_1_5))
            .h(px(ITEM_HEIGHT))
            .px(px(theme::SPACE_2))
            .rounded(px(theme::RADIUS_SM))
            .border_1()
            .border_color(theme::controls::TRANSPARENT)
            .text_size(px(theme::TEXT_SM))
            // Match the status anchors' default line box. The base button
            // uses font-size line height, which can clip glyph descenders.
            .line_height(phi())
            .text_color(theme::TEXT_MUTED)
            .cursor_pointer()
            .hover(|style| style.bg(theme::SURFACE_4))
            .focus_visible(|style| style.border_color(theme::controls::FOCUS))
            .tooltip(move |window, cx| {
                component::tooltip::Tooltip::new(destination.clone()).build(window, cx)
            })
            .on_click(move |_, window, cx| {
                this.update(cx, |shell, cx| shell.open_plugin_settings(window, cx));
            })
            .child(
                div()
                    .id("statusbar-plugin-scan-phase")
                    .min_w_0()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(phase)
                    .gpui_test_observe(),
            )
            .when_some(progress, |item, progress| {
                let done = progress.settled_files;
                let total = progress.total_files;
                let counts = t!("%{settled}/%{total}", settled = done, total = total);
                item.child(
                    div()
                        .id("statusbar-plugin-scan-counts")
                        .flex_none()
                        .font_family(theme::FONT_MONO)
                        .whitespace_nowrap()
                        .aria_label(counts.clone())
                        .child(counts.clone())
                        .gpui_test_observe(),
                )
                .when(total > 0, |item| {
                    let fraction = (done as f32 / total as f32).min(1.);
                    item.child(
                        Progress::new("statusbar-plugin-scan-progress")
                            .accessibility_label(counts)
                            .value(100. * fraction)
                            .flex_none()
                            .w(px(SCAN_TRACK_WIDTH))
                            .h(px(theme::ACCENT_BAR_W))
                            .rounded_full()
                            .bg(theme::BORDER_STRONG)
                            .child(
                                div()
                                    .id("statusbar-plugin-scan-fill")
                                    .h_full()
                                    .w(relative(fraction))
                                    .rounded_full()
                                    .bg(theme::controls::FOCUS)
                                    .gpui_test_observe(),
                            ),
                    )
                })
                .when_some(progress.current_module.as_deref(), |item, name| {
                    let name = SharedString::from(name.to_owned());
                    item.child(
                        div()
                            .id("statusbar-plugin-scan-module")
                            .min_w_0()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(theme::TEXT_FAINT)
                            .aria_label(name.clone())
                            .child(name)
                            .gpui_test_observe(),
                    )
                })
            })
            .into_any_element(),
    )
}

/// The master clock item: the observed master output's device while
/// running, the prospective master otherwise. The panel carries the full
/// names; the bar truncates.
pub(super) fn clock_item(shell: &StudioShell, cx: &Context<StudioShell>) -> AnyElement {
    let snapshot = &shell.state.read(cx).snapshot;
    let name = match presentation::master_stream(snapshot) {
        Some(stream) => sink_device_name(snapshot, stream.node),
        None => prospective_master_name(snapshot),
    };
    let label = match &name {
        Some(name) => chrome::truncate_name(name, chrome::STATUS_NAME_LIMIT),
        None => "—".to_string(),
    };
    let accessible = name.clone().unwrap_or_else(|| "—".to_string());
    let content = [
        glyph("icons/clock.svg", theme::TEXT_FAINT),
        div().whitespace_nowrap().child(label).into_any_element(),
    ];
    anchor(
        shell,
        cx,
        StatusItem::Clock,
        theme::TEXT_MUTED,
        None,
        Some(accessible.into()),
        content,
    )
}

/// The display name of the device a sink node renders to. The raw catalog
/// is the honest source here — the clock identifies a device that is or will
/// be running, which can sit outside the settings page's backend-filtered
/// rows — so resolution is the shared physical-output lookup, ASIO drivers
/// included; an unresolvable binding falls back to the node's own label.
pub(super) fn sink_device_name(
    snapshot: &AppSnapshot,
    node: moiren_core::graph::NodeId,
) -> Option<String> {
    let state = snapshot.graph.node(node)?;
    Some(
        state
            .output_endpoint_id
            .as_deref()
            .and_then(|endpoint| {
                crate::ui::state::physical_device_row(&snapshot.catalog, endpoint, false)
            })
            .map(|row| row.name.clone())
            .unwrap_or_else(|| state.label.clone()),
    )
}

/// The clock source a start would use: the prospective master's device, or
/// the engine clock — an output-free or virtual-only graph runs on it too.
fn prospective_master_name(snapshot: &AppSnapshot) -> Option<String> {
    let graph = &snapshot.graph;
    match crate::service::clock_master(&graph.graph, &graph.exports) {
        Some(node) => sink_device_name(snapshot, node),
        None => Some(t!("Engine clock").into_owned()),
    }
}

/// The statistics window's shortfall count as a reading, or `None` while the
/// window has not started (no observation has primed a baseline yet): an
/// unstarted window is unknown, never a measured zero. Once started, zero is
/// a fact and reads as `0`.
pub(super) fn xrun_window_total(stats: &crate::ui::monitoring::runtime::XrunStats) -> Option<u64> {
    stats.started_at().map(|_| stats.total())
}

/// The XRUN item: count plus the share of rendered blocks, warning colored
/// while any shortfall happened in this statistics window.
pub(super) fn xrun_item(shell: &StudioShell, cx: &Context<StudioShell>) -> AnyElement {
    let stats = &shell.state.read(cx).runtime.xruns;
    let value = match xrun_window_total(stats) {
        None => "—".to_string(),
        Some(0) => "0".to_string(),
        Some(total) => match stats.percent() {
            Some(percent) => format!(
                "{total} / {}",
                presentation::percent_text(f64::from(percent))
            ),
            None => total.to_string(),
        },
    };
    let total = stats.total();
    let value_color = if total > 0 {
        theme::WARNING
    } else {
        theme::TEXT_FAINT
    };
    let content = [
        glyph("icons/bolt-off.svg", theme::TEXT_FAINT),
        div().child(t!("XRUN")).into_any_element(),
        div()
            .font_family(theme::FONT_MONO)
            .text_color(value_color)
            .child(value)
            .into_any_element(),
    ];
    anchor(
        shell,
        cx,
        StatusItem::Xrun,
        theme::TEXT_MUTED,
        None,
        None,
        content,
    )
}

/// The performance item: the DSP load as the engine's render accounting
/// reports it, blank while no session renders.
pub(super) fn perf_item(shell: &StudioShell, cx: &Context<StudioShell>) -> AnyElement {
    let value = match shell.state.read(cx).runtime.dsp() {
        Some(load) => format!("{:.1}%", load.average),
        None => "—".into(),
    };
    let content = [
        glyph("icons/cpu.svg", theme::TEXT_FAINT),
        div()
            .font_family(theme::FONT_MONO)
            .child(value)
            .into_any_element(),
    ];
    anchor(
        shell,
        cx,
        StatusItem::Perf,
        theme::TEXT_MUTED,
        None,
        None,
        content,
    )
}

/// The processing request behind the bar while no device stream is measured:
/// the running session's applied request when one exists, the saved request
/// otherwise.
fn config_request(snapshot: &AppSnapshot) -> (&crate::service::AudioSettings, ReadoutSource) {
    match snapshot.active_audio_settings.as_ref() {
        Some(settings) => (settings, ReadoutSource::Applied),
        None => (&snapshot.audio_settings, ReadoutSource::Requested),
    }
}

/// Rate and buffer for the bar and the info panel, with the fact they came
/// from: the measured master output while one runs, the applied/saved
/// processing request otherwise.
pub(super) fn rate_and_buffer_with_source(snapshot: &AppSnapshot) -> (u32, u32, ReadoutSource) {
    if let Some(stream) = presentation::master_stream(snapshot) {
        return (
            stream.sample_rate,
            stream.buffer_frames,
            ReadoutSource::Measured,
        );
    }
    let (settings, source) = config_request(snapshot);
    (
        settings.processing.sample_rate,
        settings.processing.block_frames,
        source,
    )
}

/// The source tag as the bar paints it: a caption after the value, low
/// contrast so it never competes with the reading itself.
fn source_tag(source: ReadoutSource) -> AnyElement {
    div()
        .flex_none()
        .whitespace_nowrap()
        .text_size(px(theme::TEXT_CAPTION))
        .text_color(theme::TEXT_FAINT)
        .child(source.tag())
        .into_any_element()
}

/// The buffer item: static text, no panel — the format item's panel owns
/// the surrounding facts. The tag names the source of the frames, so a
/// request shown while stopped never reads as a measured buffer.
pub(super) fn buffer_item(shell: &StudioShell, cx: &Context<StudioShell>) -> AnyElement {
    let snapshot = &shell.state.read(cx).snapshot;
    let (rate, frames, source) = rate_and_buffer_with_source(snapshot);
    let reading = presentation::buffer_text(frames, rate);
    let description = source.description(&reading);
    let tip = SharedString::from(description.clone());
    div()
        .id("statusbar-buffer")
        .flex()
        .flex_none()
        .items_center()
        .gap(px(theme::SPACE_1_5))
        .h(px(ITEM_HEIGHT))
        .px(px(theme::SPACE_2))
        .text_size(px(theme::TEXT_SM))
        .text_color(theme::TEXT_MUTED)
        .aria_label(description)
        .tooltip(move |window, cx| component::tooltip::Tooltip::new(tip.clone()).build(window, cx))
        .child(glyph("icons/gauge.svg", theme::TEXT_FAINT))
        .child(div().font_family(theme::FONT_MONO).child(reading))
        .child(source_tag(source))
        .gpui_test_observe()
        .into_any_element()
}

/// The format item: rate and bit depth — the measured device format while
/// running, the applied/saved processing precision otherwise — with the
/// engine information panel hanging off it.
pub(super) fn format_item(shell: &StudioShell, cx: &Context<StudioShell>) -> AnyElement {
    let snapshot = &shell.state.read(cx).snapshot;
    let (rate, depth, source) = match presentation::master_stream(snapshot) {
        Some(stream) => (
            stream.sample_rate,
            t!(stream.format.title()).into_owned(),
            ReadoutSource::Measured,
        ),
        None => {
            let (settings, source) = config_request(snapshot);
            (
                settings.processing.sample_rate,
                t!(settings.processing.precision.title()).into_owned(),
                source,
            )
        }
    };
    let reading = presentation::format_short_text(rate, Some(depth.into()));
    let accessible = source.description(&reading);
    let content = [
        glyph("icons/wave.svg", theme::TEXT_FAINT),
        div()
            .font_family(theme::FONT_MONO)
            .child(reading)
            .into_any_element(),
        source_tag(source),
    ];
    anchor(
        shell,
        cx,
        StatusItem::Format,
        theme::TEXT_MUTED,
        None,
        Some(accessible.into()),
        content,
    )
}

#[cfg(test)]
mod tests {
    use super::{ReadoutSource, rate_and_buffer_with_source, sink_device_name, xrun_window_total};
    use std::time::Instant;

    /// The compact bar names the source of its rate/buffer/format readings:
    /// the saved request while no session runs, the applied request while one
    /// runs without a measured device stream. The measured branch needs a live
    /// device observation, so it is exercised by the projections' own tests.
    #[test]
    fn compact_readings_name_their_source() {
        use crate::service::{ServiceContext, snapshot};

        let mut snapshot = snapshot(&ServiceContext::default());
        assert_eq!(
            rate_and_buffer_with_source(&snapshot).2,
            ReadoutSource::Requested,
            "no session has run: the reading is the saved request"
        );
        assert_eq!(
            rate_and_buffer_with_source(&snapshot).0,
            snapshot.audio_settings.processing.sample_rate
        );
        snapshot.active_audio_settings = Some(snapshot.audio_settings.clone());
        assert_eq!(
            rate_and_buffer_with_source(&snapshot).2,
            ReadoutSource::Applied,
            "a running session's request is applied, not the unmeasured default"
        );
    }

    /// Before the first observation primes a baseline the window has not
    /// started: the bar and the panel must both read `—`, not a measured `0`.
    /// A started window with no shortfall is a real zero and stays `0`.
    #[test]
    fn the_xrun_reading_is_unknown_until_the_window_starts() {
        use crate::ui::monitoring::runtime::{StreamCounters, XrunStats};
        use moiren_core::graph::{LogicalGraph, NodeKind};

        let mut stats = XrunStats::default();
        assert_eq!(xrun_window_total(&stats), None, "no window has started");

        let node = LogicalGraph::new()
            .create_node(NodeKind::Sink, 2)
            .expect("sink node");
        let now = Instant::now();
        let counters = |xruns| StreamCounters {
            node,
            xruns,
            native_xruns: 0,
            engine_blocks: xruns * 1_000,
        };
        stats.ingest(1, &[counters(0)], now);
        assert_eq!(
            xrun_window_total(&stats),
            Some(0),
            "a measured zero is a fact, not an unknown"
        );
        stats.ingest(1, &[counters(3)], now);
        assert_eq!(xrun_window_total(&stats), Some(3));
    }

    /// The clock's sink name resolution is the shared physical-output lookup,
    /// so an ASIO master shows its driver name exactly as the devices page
    /// spells it. An unresolvable binding still falls back to the node label.
    #[test]
    fn sink_device_name_resolves_asio_outputs() {
        use crate::service::{DeviceCatalog, DeviceRow, ServiceContext, snapshot};
        use moiren_core::graph::NodeKind;
        use std::sync::Arc;

        let mut snapshot = snapshot(&ServiceContext::default());
        let graph = Arc::make_mut(&mut snapshot.graph);
        let sink = graph
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == NodeKind::Sink)
            .unwrap()
            .id();
        let entry = graph
            .nodes
            .iter_mut()
            .find(|entry| entry.id == sink)
            .unwrap();
        entry.output_endpoint_id = Some("asio:{probe}".into());
        let label = entry.label.clone();
        assert_eq!(sink_device_name(&snapshot, sink), Some(label));
        snapshot.catalog = Arc::new(DeviceCatalog {
            asio_drivers: vec![DeviceRow {
                endpoint_id: "asio:{probe}".into(),
                name: "Probe ASIO driver".into(),
            }],
            ..Default::default()
        });
        assert_eq!(
            sink_device_name(&snapshot, sink).as_deref(),
            Some("Probe ASIO driver")
        );
    }
}
