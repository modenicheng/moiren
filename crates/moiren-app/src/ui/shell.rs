//! Disposable main window views over the application-owned service projection.

use std::time::{Duration, Instant};

pub(crate) use gpui_kit::prelude::*;
pub(crate) use gpui_kit::*;
pub(crate) use moiren_i18n::t;

pub(crate) use super::actions;
pub(crate) use super::monitoring::{ClipLatch, DisplayLevel, MeterDisplay, MeterSubscriptions};
use super::pages::{self, Page, WorkspaceView};
pub(crate) use super::pages::{devices, graph, matrix, mixer, settings};
pub(crate) use super::state::UiState;
pub(crate) use super::theme;
pub(crate) use super::theme::RoleText;
pub(crate) use super::widgets::action_assets::ActionIcon;
pub(crate) use super::widgets::action_assets::{ActionAssets, register_fonts};
pub(crate) use super::widgets::actions::{ActionButton, ButtonVariant, ControlSize, IconButton};
pub(crate) use super::widgets::navigation::{WindowAction, WindowControlButton, WorkspaceTab};
pub(crate) use crate::service::{AppHandle, AppRequest, ServiceRuntime, SessionPhase};
pub(crate) use pages::graph::graph_canvas::Camera;
// The shared slider/click-to-type editing kernel (private import: shell is a
// consumer, not a forwarding station, for it).
use crate::ui::editors;

#[cfg(feature = "gpui-test")]
use bootstrap::OwnedService;
use bootstrap::pump_wait;
pub use bootstrap::run;
#[cfg(all(test, feature = "gpui-test"))]
pub(crate) use bootstrap::{bind_graph_history_shortcuts, bind_shell_shortcuts};
pub(crate) use metering::{AppMeterView, MeteringInfra};

/// Presentation survives hiding independently of the service/audio lifetime.
/// `visible` is the one visibility truth: whether the platform presents the
/// window (shown and not minimized, gpui's `WindowVisibility`). The
/// platform's visibility observer writes it on every report and the
/// control-side poll reconciles it against the platform every tick
/// ([`StudioShell::reconcile_visibility`]), so it can be stale for at most
/// one tick.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct WindowPresentation {
    pub visible: bool,
    pub workspace: WorkspaceView,
}

impl WindowPresentation {
    /// The page the workspace is on — the shown page, or the one Settings
    /// resumes to while it replaces the workspace ([`WorkspaceView::page`]).
    pub fn page(&self) -> Page {
        self.workspace.page()
    }

    pub fn show(&mut self) {
        self.visible = true;
    }
    pub fn hide_to_tray(&mut self) {
        self.visible = false;
    }
}

const SHELL_KEY_CONTEXT: &str = "StudioShell";

/// Cross-page double-click detection (design 20 §4): the last selectable
/// element press (target hash + time).
#[derive(Default)]
struct PressTracker {
    last: Option<(u64, Instant)>,
}

/// The caller's stake in one [`StudioShell::pump_tick`] notify decision. The
/// tick always notifies when the drained state or the meter observations
/// changed; `force` adds an unconditional reason to repaint (the desktop
/// repaints a window restored from minimized, or one whose visibility flag
/// it just reconciled), and `mute` absorbs the notify entirely (an iconic
/// window must not wake the frame pipeline). The headless twin passes the
/// default: no extra reason, never muted.
#[derive(Default)]
struct RepaintTerms {
    force: bool,
    mute: bool,
}

/// Root view: toolbar, active page, status bar.
pub struct StudioShell {
    pub(crate) focus: FocusHandle,
    pub(crate) state: Entity<UiState>,
    pub(crate) chrome: chrome::ShellChrome,
    pub(crate) selection: graph::Selection,
    /// Cross-page double-click detection: the last selectable-element press
    /// (target hash + time); single clicks select, double clicks also open
    /// the inspector.
    press: PressTracker,
    pub(crate) metering: MeteringInfra,
    pub(crate) settings: settings::SettingsPageState,
    plugin_actions: plugin_actions::PluginActions,
    /// Live preference values plus the quiet-save machinery (design 20 §4).
    pub(crate) preferences: preferences::PreferenceStore,
    /// Recovery autosave: where the working document is written, the state it
    /// was last saved from, and the in-flight debounce/write machinery.
    pub(crate) autosave: autosave::Autosave,
    pub(crate) devices: devices::DevicesPageState,
    pub(crate) project_io: project::ProjectIo,
    #[cfg(feature = "gpui-test")]
    test_page: Option<Entity<PageCell>>,
    pub(crate) presentation: WindowPresentation,
    /// Set by [`Self::set_page`] whenever the shown page changes: the next
    /// render hands keyboard focus to the new page ([`Self::settle_page_focus`])
    /// because the previous page's focus handle was unmounted with it.
    page_focus_pending: bool,
    pub(crate) graph_gestures: graph::GraphInteractionState,
    pub(crate) graph_view: graph::page::GraphViewState,
    pub(crate) matrix: matrix::MatrixPageState,
    /// The inspector column and node library's shell-owned state groups
    /// (design 20 §4). Cached panels' scroll offsets ride the panel keys,
    /// since a cached panel replays baked paint coordinates until its key
    /// changes.
    pub(crate) inspector: Entity<crate::ui::inspector::InspectorView>,
    pub(crate) library: sidebar::LibraryState,
    pub(crate) mixer: mixer::MixerPageState,
    /// Render/frame instrumentation for the whole window (shell, chrome,
    /// every page), written by ui_capture and the gpui-test assertions.
    /// Lives on the shell because its scope is the window, not the mixer.
    #[cfg(feature = "gpui-test")]
    pub(crate) trace: std::cell::RefCell<performance::MeterTrace>,
    /// The window host (main window, tray, mixer flyout) as a weak handle.
    /// The desktop owns the window lifecycle and calls back into the shell,
    /// so the shell must not keep it alive.
    pub(crate) desktop: Option<WeakEntity<desktop::Desktop>>,
    window_state: crate::project::WindowState,
    /// Precision-touchpad subclass state (Windows pointer input). Held for
    /// its Drop: unregisters the Win32 subclass when the shell goes away.
    #[cfg(windows)]
    #[allow(dead_code)]
    pub(crate) touchpad: super::touchpad::TouchpadRegistration,
}

impl StudioShell {
    #[cfg(feature = "gpui-test")]
    fn spawn_poll(&self, cx: &mut Context<Self>) {
        let handle = self.state.read(cx).handle.clone();
        cx.spawn(async move |this, cx: &mut AsyncApp| {
            let mut seen = handle.publish_generation();
            loop {
                pump_wait(cx, &handle, seen, Duration::from_millis(33)).await;
                seen = handle.publish_generation();
                // Stop polling once the shell view is gone (window closed).
                if this
                    .update(cx, |shell, cx| {
                        shell.pump_tick(cx, RepaintTerms::default());
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    /// One control-side pump tick: the per-tick sequence the desktop poll
    /// (`desktop::Desktop::poll`) and the headless twin [`Self::spawn_poll`]
    /// share, defined once so the two loops cannot drift apart again.
    /// Drains the session state — quitting the app once it reaches
    /// [`SessionPhase::Exited`] — then finishes a pending project load,
    /// advances recovery autosave, and pumps the meter observations while no
    /// animation frames are wanted, notifying the shell when something
    /// display-bearing changed. Returns whether the drained state reported
    /// changes, so callers with their own windows (the desktop's tray
    /// flyout) can piggyback a notify on it.
    ///
    /// `repaint` folds the caller's own terms into the notify decision; see
    /// [`RepaintTerms`].
    fn pump_tick(&mut self, cx: &mut Context<Self>, repaint: RepaintTerms) -> bool {
        let changed = self.state.update(cx, |state, cx| {
            let changed = state.poll();
            if state.snapshot.phase == SessionPhase::Exited {
                cx.quit();
            }
            changed
        });
        if changed {
            self.sync_plugin_scan_preferences(cx);
        }
        self.finish_project_load(cx);
        self.poll_autosave(cx);
        graph::virtual_apps::sync_monitoring(self, cx);
        let meters_changed = !self.frames_wanted(cx) && self.pump_meters(cx);
        // The performance panel's CPU history samples once a second from this
        // pump; the repaint only matters while its panel is open — closed,
        // the next natural frame (an open, a publish) picks the history up.
        let perf_changed = self.chrome.perf.tick(Instant::now())
            && self.chrome.status_popup == Some(status::StatusItem::Perf);
        if (changed || meters_changed || perf_changed || repaint.force) && !repaint.mute {
            cx.notify();
        }
        changed
    }

    /// Whether the window may animate right now: the platform presents it,
    /// settings closed, session running, and on a page that mounts meter hot
    /// layers ([`Self::page_has_live_surface`]). Page membership stands in
    /// for mounting because leftover meter demand on a page with no hot
    /// layer must not starve the control-side poll.
    fn frames_eligible(&self, cx: &App) -> bool {
        let snapshot = &self.state.read(cx).snapshot;
        self.presentation.visible
            && self.page_has_live_surface()
            && snapshot.phase == SessionPhase::Running
    }

    /// Whether the shown workspace mounts a meter hot layer. Graph and Mixer
    /// always do. Matrix mounts none of its own, so only the inspector's
    /// live node meter counts: open, a node selected, and no route (the
    /// connection inspector shows no meter surface). Settings and the other
    /// pages mount nothing. One rule for the frame gate above and the root
    /// render's hidden-meter pump: were the two to disagree, a Matrix frame
    /// with a selected node would release the inspector's demand on every
    /// render while the meter layer re-registered it on every pump,
    /// re-keying the cached inspector panel each frame.
    fn page_has_live_surface(&self) -> bool {
        match self.presentation.workspace {
            WorkspaceView::Page(Page::Graph | Page::Mixer) => true,
            WorkspaceView::Page(Page::Matrix) => {
                self.chrome.inspector_open
                    && self.selection.node.is_some()
                    && self.selection.route.is_none()
            }
            _ => false,
        }
    }

    /// Reconciles the stored visibility flag with the platform's live state,
    /// which the desktop poll reads every tick next to the iconic check. The
    /// visibility observer is the flag's event-fed writer, and it only hears
    /// what the platform reports: a change the platform never reports leaves
    /// the flag stale for good — frames stop arming and the poll pumps every
    /// meter as hidden. The poll keeps running while frames are disarmed, so
    /// the heal lives there, not in render. Both directions reconcile — a
    /// flag that says visible over a window the platform is not presenting is
    /// as wrong as the reverse. The platform state read here is the same pair
    /// gpui samples (`IsWindowVisible && !IsIconic`), so this heals staleness
    /// relative to that pair and nothing else: Windows reports a fully
    /// covered window as visible, and occlusion itself changes nothing here.
    /// Returns whether the flag changed, so the caller folds one repaint into
    /// the tick.
    fn reconcile_visibility(&mut self, visible: bool) -> bool {
        let changed = self.presentation.visible != visible;
        self.presentation.visible = visible;
        changed
    }

    /// Whether the window should keep taking display-rate frames: something
    /// registered demand with the arbiter and the window may animate. While
    /// false the vsync loop stands down and the control-side poll alone keeps
    /// the observations current, so a fully silent session costs no animation
    /// frames at all.
    pub(crate) fn frames_wanted(&self, cx: &App) -> bool {
        // A graph gesture bypasses the meter eligibility gate: the canvas is
        // interactive whether or not a session runs and every meter rests.
        // Only the page that mounts the canvas may speak for a gesture,
        // though: a grab that outlived the page (some lifecycle path missed
        // the mouse-up) must not starve the control-side poll, which is the
        // only meter pump the pages without hot layers have.
        (self.drag_active() && self.presentation.workspace == WorkspaceView::Page(Page::Graph))
            || (self.frames_eligible(cx) && self.metering.frame_demand.any())
            // Application meters run on the process-loopback capture owner,
            // not the engine, so they keep animating with the session
            // stopped: this arm deliberately sits outside `frames_eligible`
            // (which requires Running) and outside `meters_in_motion`
            // (which is only read inside that gate).
            || (self.application_meters_visible() && self.metering.application_motion)
            // The media row handle's crossfade owns a few frames of its own:
            // the swap between the grip and the playing bars must finish
            // even while the session is stopped and every meter rests, so
            // this arm deliberately sits outside `frames_eligible` too.
            || self.handle_fading()
    }

    /// Whether a media row's handle crossfade is still running: the frame
    /// loop must keep running until it settles, whatever the meters and the
    /// session do. The page check stands in for the hot layer mounting, the
    /// same way the gesture arm above speaks for the canvas.
    fn handle_fading(&self) -> bool {
        self.presentation.workspace == WorkspaceView::Page(Page::Graph)
            && self
                .graph_view
                .media_handle_fade
                .is_some_and(|fade| !fade.settled(Instant::now()))
    }

    /// Drops a settled handle crossfade so the frame loop stands down.
    pub(crate) fn expire_handle_fade(&mut self) {
        if self
            .graph_view
            .media_handle_fade
            .is_some_and(|fade| fade.settled(Instant::now()))
        {
            self.graph_view.media_handle_fade = None;
        }
    }

    /// Whether a graph canvas gesture is in flight (rubber band, pan, node
    /// or connection drag, knob drag, or a media-card gesture: a track-row
    /// reorder past its threshold or an armed waveform scrub).
    pub(crate) fn drag_active(&self) -> bool {
        self.graph_gestures.selection_drag.is_some()
            || self.graph_gestures.pan_grab.is_some()
            || self.graph_gestures.node_drag.is_some()
            || self.graph_gestures.connection_drag.is_some()
            || self.graph_gestures.knob_drag.is_some()
            || self.graph_gestures.application.is_some()
            || self.graph_gestures.media_seek.is_some()
            || self
                .graph_gestures
                .media
                .as_ref()
                .is_some_and(|gesture| gesture.moved)
    }

    /// Escape reaches the focused graph canvas before it bubbles to the
    /// shell. Both routes restore the same editor, but a gesture, text field
    /// or open menu gets first refusal. Focus loss alone is not Escape.
    pub(crate) fn restore_eq_view(&mut self, cx: &mut Context<Self>) {
        let can_restore = {
            let inspector = self.inspector.read(cx);
            inspector.dials.eq_expanded.is_some()
                && !self.inline_editor_open(cx)
                && inspector.dials.eq_drag.is_none()
        };
        if can_restore
            && !self.drag_active()
            && !self.chrome.project_menu
            && self.graph_view.context_menu.is_none()
            && self.graph_view.binding_menu.is_none()
            && self.graph_view.playlist_menu.is_none()
        {
            self.inspector.update(cx, |inspector, _| {
                inspector.dials.eq_expanded = None;
            });
            cx.notify();
        }
    }

    pub(crate) fn set_page(&mut self, page: Page, cx: &mut Context<Self>) {
        // Switching unmounts the page, so an in-flight gesture never sees
        // its closing mouse-up (the new page's background has none of the
        // old handlers); cancel it here or it stays armed across pages.
        // The strip faders and their slider slots follow the same rule: a
        // drag left dragging would keep its write-back suppressed after the
        // switch (issue #81).
        self.cancel_active_gesture(cx);
        self.cancel_open_entries(cx);
        // The canvas tooltip follows the page: nothing is pending across a
        // switch, and the overlay's bubble (or its armed show delay)
        // collapses at once.
        self.graph_view.media_tooltip = None;
        self.graph_view
            .media_tooltip_overlay
            .update(cx, |overlay, cx| overlay.hide(cx));
        // Selecting a tab also leaves the Settings page: the tab strip stays
        // clickable while Settings shows, and a click switches away from it.
        if !matches!(
            self.presentation.workspace,
            WorkspaceView::Page(shown) if shown == page
        ) {
            self.page_focus_pending = true;
        }
        self.presentation.workspace = WorkspaceView::Page(page);
        self.window_state.workspace = desktop::workspace(page);
        self.dismiss_overlays(cx);
        #[cfg(feature = "gpui-test")]
        if let Some(cell) = &self.test_page {
            cell.update(cx, |cell, _| cell.page = page);
        }
        cx.notify();
    }
}

/// Headless page holder: lets tests switch pages without the full shell.
#[derive(Default)]
pub struct PageCell {
    pub page: Page,
}

impl Render for PageCell {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full()
    }
}

/// Tests construct the production shell, including navigation and service callbacks.
#[cfg(feature = "gpui-test")]
pub fn shell_for_tests(
    state: Entity<UiState>,
    page: Entity<PageCell>,
    window: &mut Window,
    cx: &mut Context<StudioShell>,
) -> StudioShell {
    let mut shell = StudioShell::new(state, window, cx, None);
    shell.test_page = Some(page);
    // Headless tests must never write the developer's real configuration.
    shell.preferences.path = None;
    shell.autosave.path = None;
    shell
}

// Re-exported so the window submodules keep picking it up through `use super::*`.
pub(crate) use crate::ui::observe::TestObserve;

pub(crate) mod autosave;
mod bootstrap;
#[cfg(feature = "gpui-test")]
pub(crate) mod capture;
pub(crate) mod chrome;
pub(crate) mod desktop;
#[cfg(feature = "gpui-test")]
pub use capture::run_ui_capture;
pub(crate) mod controls;
pub(crate) mod fault_popover;
pub(crate) mod hot;
mod metering;
pub(crate) mod native;
pub(crate) mod panel;
#[cfg(feature = "gpui-test")]
mod performance;
mod plugin_actions;
pub(crate) mod preferences;
pub(crate) mod project;
pub(crate) mod sidebar;
#[cfg(any(test, feature = "gpui-test"))]
pub(crate) mod test_harness;
#[cfg(any(test, feature = "gpui-test"))]
pub use test_harness::{finish_service, initial_projection, spawn_service, wait_for, wait_until};
#[cfg(feature = "gpui-test")]
pub use test_harness::{settle_panels, shell_with_state, test_shell};
pub(crate) mod status;
#[cfg(all(test, feature = "gpui-test"))]
pub(crate) mod tests;
mod tray_mixer;

impl StudioShell {
    /// Render-time reconciliation passes (design 20 §5, PR10): one entry
    /// point for the per-frame sync hooks that reconcile nested model
    /// entities (settings save completion, mixer/inspector/editor
    /// controls, the binding menu, the fault popover, focus keeping) with
    /// shell state before the tree is built. The order is load-bearing —
    /// each pass may read what an earlier one wrote — and is preserved
    /// verbatim from the pre-aggregation render.
    fn sync_presentation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_plugin_scan_preferences(cx);
        self.finish_settings_save(cx);
        self.keep_settings_focus(window, cx);
        self.finish_node_spawn(cx);
        graph::sync_binding_menu(self, cx);
        graph::sync_playlist_menu(self, cx);
        graph::sync_media_clear(self, cx);
        graph::sync_media_scroll(self, cx);
        fault_popover::sync(self, cx);
        status::sync(self, window);
        self.sync_node_name(window, cx);
        self.sync_danger(cx);
        self.sync_media_playlist_edit(cx);
        self.keep_graph_focus(window, cx);
        self.keep_shell_focus(window, cx);
        self.settle_page_focus(window, cx);
        self.sync_export_controls(window, cx);
        self.sync_mixer_controls(window, cx);
        self.sync_matrix_presentation(cx);
        self.sync_inspector_dials(window, cx);
    }
}

impl Render for StudioShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.chrome.frames.shell_renders += 1;
        #[cfg(feature = "gpui-test")]
        {
            self.trace.borrow_mut().shell_renders += 1;
        }
        self.sync_presentation(window, cx);
        // An iconic window never presents, but the platform vsync thread
        // still re-invalidates it every tick and such frames render
        // unconditionally, so a minimized window would otherwise keep paying
        // full tree construction forever (#38). The first render after
        // restore rebuilds the real tree.
        if native::window_is_iconic(window) {
            return div().into_any_element();
        }
        #[cfg(feature = "gpui-test")]
        if let Some(page) = &self.test_page {
            // The cell drives the page only: an open Settings page keeps its
            // open state across the sync and merely resumes to the cell's
            // page, exactly as the old page-only write did.
            let page = page.read(cx).page;
            self.presentation.workspace = match self.presentation.workspace {
                WorkspaceView::Settings { .. } => WorkspaceView::Settings { resume: page },
                WorkspaceView::Page(_) => WorkspaceView::Page(page),
            };
        }
        let compact = f32::from(window.viewport_size().width) < theme::NARROW_WINDOW_BREAKPOINT;
        // Design 21 §2: the breakpoint adaptation is enter-only. Crossing
        // below the breakpoint collapses the side panels; growing back above
        // it must not force-restore them — the panels stay as the user left
        // them (closed before shrinking, or rearranged while compact) and the
        // user re-opens them manually. The flag itself still flips both ways,
        // so every compact layout adaptation stays reversible.
        if compact && !self.chrome.compact {
            self.chrome.sidebar_open = false;
            self.chrome.inspector_open = false;
        }
        self.chrome.compact = compact;
        // A widened EQ or spectrum plot is temporary, never a persistent
        // mixer/layout preference (both ride `eq_expanded`): it survives only
        // while the inspector is open on the page it was widened from
        // (Graph, Mixer or Matrix), the same EQ or SpectrumAnalyzer is still
        // the selected node — a route selection swaps in the connection
        // inspector, which has no wide plot — and its parameters section is
        // open.
        let eq_expanded_id = self.inspector.read(cx).dials.eq_expanded;
        if let Some(id) = eq_expanded_id
            && (!self.chrome.inspector_open
                || self.selection.node != Some(id)
                || self.selection.route.is_some()
                || !matches!(
                    self.presentation.workspace,
                    WorkspaceView::Page(Page::Graph | Page::Mixer | Page::Matrix)
                )
                || !self
                    .inspector
                    .read(cx)
                    .section_open(crate::ui::inspector::InspectorSection::NodeParameters)
                || !matches!(
                    self.state.read(cx).snapshot.graph.kind_of(id),
                    Some(
                        moiren_core::graph::NodeKind::Eq
                            | moiren_core::graph::NodeKind::SpectrumAnalyzer
                    )
                ))
        {
            self.inspector.update(cx, |inspector, _| {
                inspector.dials.eq_expanded = None;
            });
        }
        self.sync_buffer_editor(window, cx);
        // The same page rule as the frame gate, so a Matrix frame that shows
        // the node inspector keeps its meter demand instead of pumping the
        // meters as hidden below (see `page_has_live_surface`).
        let visible = window.is_visible() && self.page_has_live_surface();
        // Meter pumping lives in the pages' dedicated meter-frame views
        // (Graph and Mixer each own one), so animation frames no longer
        // notify this root. A drawn frame still rebuilds the root element;
        // the cached pages splice instead of re-rendering their contents.
        self.refresh_observation_nodes(cx);
        // Graph and Mixer demand is retained with their cached controls,
        // which re-register on a cache rebuild. Clearing on an ordinary
        // frame would unsubscribe meters that remain visible; other pages
        // hold no canvas-level demand of their own (the Matrix inspector's
        // node demand rides `update_node_meters`, never these canvas sets).
        if !matches!(
            self.presentation.workspace,
            WorkspaceView::Page(Page::Graph | Page::Mixer)
        ) {
            self.metering.meter_points.set((false, false));
            self.metering.node_meter_points.borrow_mut().clear();
            self.metering.node_spectrum_points.borrow_mut().clear();
        }
        if !visible {
            self.metering
                .meters
                .update(&self.state.read(cx).snapshot, false);
            self.update_node_meters(false, cx);
        }
        div()
            .id("studio-shell")
            .track_focus(&self.focus)
            .key_context(SHELL_KEY_CONTEXT)
            .when(
                self.inline_editor_open(cx)
                    || self.library.popover.is_some()
                    || self.settings.menu.is_some()
                    || self.inspector.read(cx).dials.eq_expanded.is_some()
                    || (matches!(
                        self.presentation.workspace,
                        WorkspaceView::Page(Page::Matrix | Page::Mixer)
                    ) && (self.selection.has_any()
                        || self.matrix.is_dragging()
                        || self.mixer.is_dragging())),
                |root| {
                    root.on_key_down(cx.listener(|shell, event: &gpui_kit::KeyDownEvent, _, cx| {
                        if event.keystroke.key == "escape" {
                            // Escape cancels an open inline numeric editor —
                            // valid or refused — without committing, before
                            // closing a value menu, restoring EQ, or clearing
                            // canvas selection.
                            if shell.cancel_open_entries(cx) {
                                cx.notify();
                                cx.stop_propagation();
                                return;
                            }
                            if shell.library.popover.take().is_some() {
                                cx.notify();
                                cx.stop_propagation();
                                return;
                            }
                            if shell.settings.menu.take().is_some() {
                                cx.notify();
                                cx.stop_propagation();
                                return;
                            }
                            if shell.inspector.read(cx).dials.eq_expanded.is_some() {
                                shell.restore_eq_view(cx);
                            } else if matches!(
                                shell.presentation.workspace,
                                WorkspaceView::Page(Page::Matrix | Page::Mixer)
                            ) {
                                if shell.presentation.workspace == WorkspaceView::Page(Page::Mixer)
                                    && shell.mixer.presentation.input_popover.take().is_some()
                                {
                                    cx.notify();
                                    return;
                                }
                                let ended_drag =
                                    shell.matrix.cancel_drag() || shell.mixer.cancel_drag();
                                let cleared = if shell.selection.has_any() {
                                    shell.clear_canvas_selection();
                                    true
                                } else {
                                    false
                                };
                                if ended_drag || cleared {
                                    cx.notify();
                                }
                            }
                        }
                    }))
                },
            )
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(theme::surface::CANVAS)
            .text_color(theme::fg::PRIMARY)
            .font_family(theme::FONT_UI)
            .text_size(px(theme::TEXT_MD))
            .child(chrome::toolbar_for_page(self, window))
            .when_some(
                self.project_io.startup_recovery.as_deref(),
                |view, reason| view.child(project::startup_recovery(self, reason, cx)),
            )
            .child({
                // Settings is a workspace page, not an overlay: it
                // replaces the page + inspector column entirely, so a
                // canvas gesture can never reach a hidden workspace.
                let row = div()
                    .id("workspace-row")
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .min_w_0();
                match self.presentation.workspace {
                    WorkspaceView::Settings { .. } => row.child(settings::mount(self, window)),
                    WorkspaceView::Page(page) => row
                        .child(match page {
                            Page::Graph => graph::page::mount(self, window, cx),
                            Page::Mixer => mixer::page::page(self, window, cx),
                            Page::Matrix => matrix::page(self, cx),
                            Page::Devices => devices::mount(self, window, cx),
                        })
                        .child(self.inspector.clone()),
                }
            })
            .child(chrome::status_for_page(self, window))
            // Clicking anywhere outside an open inline editor commits it, and
            // outside an open status-bar panel closes it; editors and the
            // bar's items stop presses inside their own bounds from
            // propagating, so a press that reaches this root listener
            // therefore landed outside both, and the bubble phase runs it
            // after whatever deeper handler the press targeted.
            .on_mouse_down(MouseButton::Left, {
                let shell = cx.entity();
                move |_, _, cx| {
                    shell.update(cx, |shell, cx| {
                        if editors::commit_active_editor(shell, cx)
                            | shell.commit_inspector_dial(cx)
                        {
                            cx.notify();
                        }
                        shell.status_dismiss_outside(cx);
                    });
                }
            })
            .when(self.chrome.project_menu, |v| {
                v.child(project::menu(self, cx))
            })
            .when(self.library.popover.is_some(), |v| {
                v.child(graph::library_popover_overlay(self, window, cx))
            })
            .when(self.graph_view.context_menu.is_some(), |v| {
                v.child(graph::context_menu_overlay(self, window, cx))
            })
            .when(self.graph_view.binding_menu.is_some(), |v| {
                v.child(graph::binding_menu_overlay(self, window, cx))
            })
            .when(self.graph_view.playlist_menu.is_some(), |v| {
                v.child(graph::playlist_menu_overlay(self, window, cx))
            })
            .when(self.settings.menu.is_some(), |v| {
                v.child(settings::menu_overlay(self, window, cx))
            })
            .when(self.chrome.fault_popover.is_some(), |v| {
                v.child(fault_popover::overlay(self, window, cx))
            })
            .on_action(cx.listener(|shell, _: &actions::Undo, window, cx| {
                shell.undo_redo_graph(false, window, cx);
            }))
            .on_action(cx.listener(|shell, _: &actions::Redo, window, cx| {
                shell.undo_redo_graph(true, window, cx);
            }))
            .on_action(
                cx.listener(|shell, _: &actions::SwitchToGraph, window, cx| {
                    shell.switch_workspace_shortcut(Page::Graph, window, cx);
                }),
            )
            .on_action(
                cx.listener(|shell, _: &actions::SwitchToMixer, window, cx| {
                    shell.switch_workspace_shortcut(Page::Mixer, window, cx);
                }),
            )
            .on_action(
                cx.listener(|shell, _: &actions::SwitchToMatrix, window, cx| {
                    shell.switch_workspace_shortcut(Page::Matrix, window, cx);
                }),
            )
            .on_action(
                cx.listener(|shell, _: &actions::SwitchToDevices, window, cx| {
                    shell.switch_workspace_shortcut(Page::Devices, window, cx);
                }),
            )
            .on_action(
                cx.listener(|shell, _: &actions::ToggleSettings, window, cx| {
                    shell.toggle_settings_shortcut(window, cx);
                }),
            )
            .on_action(cx.listener(|shell, _: &actions::SaveProject, window, cx| {
                shell.save_project_shortcut(false, window, cx);
            }))
            .on_action(
                cx.listener(|shell, _: &actions::SaveProjectAs, window, cx| {
                    shell.save_project_shortcut(true, window, cx);
                }),
            )
            .on_action(cx.listener(|shell, _: &actions::OpenProject, window, cx| {
                shell.open_project_shortcut(window, cx);
            }))
            .into_any_element()
    }
}

impl StudioShell {
    /// Stable identity for a selectable element (canvas node, wire, mixer
    /// strip, matrix cell) used by double-click detection.
    pub(super) fn element_key(kind: &str, id: impl std::hash::Hash) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        kind.hash(&mut hasher);
        id.hash(&mut hasher);
        hasher.finish()
    }

    /// Records a press on a selectable element and reports whether it closes
    /// a double-click pair with the previous press of the same element.
    pub(super) fn element_double_clicked(&mut self, key: u64) -> bool {
        let now = Instant::now();
        let double = self.press.last.is_some_and(|(previous, at)| {
            previous == key && now.duration_since(at) <= Duration::from_millis(400)
        });
        self.press.last = Some((key, now));
        double
    }

    /// Expands the inspector from a double click or an explicit open action;
    /// compact widths give its space back by closing the library.
    pub(super) fn open_inspector(&mut self) {
        self.chrome.inspector_open = true;
        if self.chrome.compact {
            self.chrome.sidebar_open = false;
        }
    }

    /// True when a text field anywhere in the shell owns focus: the graph
    /// search plus every family of [`Self::text_input_entities`] keep typing
    /// shortcuts (and their undo) for themselves.
    fn typing_focus(&self, focused: &FocusHandle, cx: &App) -> bool {
        self.graph_view.node_search.read(cx).focus_handle(cx) == *focused
            || self
                .settings
                .editor
                .buffer_inputs
                .globals()
                .iter()
                .any(|input| input.read(cx).focus_handle(cx) == *focused)
            || self
                .text_input_entities(cx)
                .iter()
                .any(|input| input.read(cx).focus_handle(cx) == *focused)
    }

    /// Every text-input entity the shell renders nested in a cached panel:
    /// the inline node rename, the mixer's click-to-type families, the
    /// inspector rotary editor, and the export drafts. [`Self::typing_focus`]
    /// and the inspector panel's nested observers consume this single walk,
    /// so a new editor family cannot land in one enumeration site and miss
    /// the other (the shared root cause of audit SD-1/SD-2).
    pub(crate) fn text_input_entities(
        &self,
        cx: &App,
    ) -> Vec<Entity<component::input::InputState>> {
        let inspector = self.inspector.read(cx);
        let mut inputs = vec![
            inspector.node_name.clone(),
            inspector.media_playlist_name.clone(),
            self.library.plugin_search.clone(),
            self.settings.plugins.search.clone(),
        ];
        inputs.extend(self.mixer.presentation.text_input_entities().cloned());
        inputs.push(inspector.dials.input.clone());
        inputs.extend(self.devices.export_controls.input_entities());
        inputs.push(self.settings.editor.buffer_inputs.device().clone());
        inputs
    }

    /// Every mixer-style slider slot the shell owns in one walk: the strip
    /// faders, the sends, the inspector's faders and rotary
    /// parameters (the tray flyout keeps its own slots in its own window,
    /// whose shortcuts never reach this shell). [`Self::cancel_active_drags`]
    /// consumes this single walk so a new slot family cannot land in one
    /// enumeration site and keep its drags un-cancellable — the same
    /// single-walk rule as [`Self::text_input_entities`].
    fn slider_slots<'a>(&'a self, cx: &'a App) -> impl Iterator<Item = &'a editors::SliderSlot> {
        self.mixer
            .presentation
            .faders
            .values()
            .chain(self.mixer.presentation.sends.values())
            .chain(self.mixer.presentation.inspector_faders.values())
            .chain(self.graph_gestures.faders.values())
            .chain(self.inspector.read(cx).dials.slots.values())
    }

    /// Closes transient menus and popovers when switching pages or entering Settings.
    pub(crate) fn dismiss_overlays(&mut self, cx: &mut Context<Self>) {
        self.chrome.project_menu = false;
        self.chrome.fault_popover = None;
        self.library.popover = None;
        self.graph_view.context_menu = None;
        self.graph_view.binding_menu = None;
        self.graph_view.playlist_menu = None;
        self.settings.menu = None;
        self.mixer.presentation.input_popover = None;
        self.status_dismiss_outside(cx);
    }

    pub(crate) fn open_plugin_browser_for_replace(
        &mut self,
        node: moiren_core::graph::NodeId,
        cx: &mut Context<Self>,
    ) {
        if !matches!(
            self.presentation.workspace,
            WorkspaceView::Page(Page::Graph)
        ) {
            self.set_page(Page::Graph, cx);
        }
        self.chrome.sidebar_open = true;
        if self.chrome.compact {
            self.chrome.inspector_open = false;
        }
        self.library.tab = sidebar::LibraryTab::Plugins;
        self.library.replace_target = Some(node);
        cx.notify();
    }

    /// Cancels every in-flight slider drag: a journal step landing under a
    /// live drag (audit SD-7), and — through
    /// [`Self::cancel_canvas_gestures`] (journal shortcuts) and
    /// [`Self::cancel_active_gesture`] (every lifecycle path that drops the
    /// drag's closing mouse-up: page switch, window deactivation), where the
    /// stuck `dragging` flag would suppress the snapshot write-back forever
    /// (issue #81). Returns whether any drag was in flight, so the caller
    /// can fold that into its notify decision.
    pub(crate) fn cancel_active_drags(&self, cx: &App) -> bool {
        let mut cancelled = false;
        for slot in self.slider_slots(cx) {
            if slot.dragging.get() || slot.rotary_press.get().is_some() {
                slot.cancel_drag();
                cancelled = true;
            }
        }
        cancelled
    }

    /// Ctrl+Z / Ctrl+Y: step the service graph journal. Typing focus and
    /// modal settings keep the shortcut for themselves.
    pub(crate) fn undo_redo_graph(&mut self, redo: bool, window: &Window, cx: &mut Context<Self>) {
        let can_step = {
            let state = self.state.read(cx);
            if redo {
                state.snapshot.graph.can_redo
            } else {
                state.snapshot.graph.can_undo
            }
        };
        if !can_step || self.presentation.workspace.is_settings() {
            return;
        }
        // A focused text field owns ctrl-z; undoing the graph out from under
        // a keystroke the user is typing would be a surprise.
        if self.typing_keeps_the_keyboard(window, cx) {
            return;
        }
        // Undo outranks every in-flight gesture (audit SD-7): a fader drag
        // holds the write-back down, so the undone value would stay invisible
        // until release and the release would then land the stale pointer
        // value over it, and a canvas drag (a wire being pulled, a card being
        // moved, a rubber band) would aim its release at topology the step
        // just replaced. Cancelling first reopens the write-back and drops
        // each gesture's tail; moving the pointer again starts a fresh drag.
        self.cancel_canvas_gestures(cx);
        self.state.update(cx, |state, _| {
            state.dispatch(if redo {
                AppRequest::RedoGraph
            } else {
                AppRequest::UndoGraph
            });
        });
        cx.notify();
    }

    /// True when `focused` belongs to a known text input that is currently
    /// collapsed or on an unmounted page/tab, so it must not swallow shell
    /// shortcuts or block focus recovery.
    fn typing_handle_is_hidden(&self, focused: &FocusHandle, cx: &App) -> bool {
        let on_graph = matches!(
            self.presentation.workspace,
            WorkspaceView::Page(Page::Graph)
        );
        let on_devices = matches!(
            self.presentation.workspace,
            WorkspaceView::Page(Page::Devices)
        );
        let on_settings = self.presentation.workspace.is_settings();
        if self.graph_view.node_search.read(cx).focus_handle(cx) == *focused {
            return !on_graph
                || !self.chrome.sidebar_open
                || self.library.tab != sidebar::LibraryTab::Nodes;
        }
        if self.library.plugin_search.read(cx).focus_handle(cx) == *focused {
            return !on_graph
                || !self.chrome.sidebar_open
                || self.library.tab != sidebar::LibraryTab::Plugins;
        }
        if self.settings.plugins.search.read(cx).focus_handle(cx) == *focused
            || self
                .settings
                .editor
                .buffer_inputs
                .globals()
                .iter()
                .any(|input| input.read(cx).focus_handle(cx) == *focused)
        {
            return !on_settings;
        }
        if self
            .settings
            .editor
            .buffer_inputs
            .device()
            .read(cx)
            .focus_handle(cx)
            == *focused
            || self
                .devices
                .export_controls
                .input_entities()
                .iter()
                .any(|input| input.read(cx).focus_handle(cx) == *focused)
        {
            return !on_devices;
        }
        let inspector = self.inspector.read(cx);
        if inspector.node_name.read(cx).focus_handle(cx) == *focused
            || inspector.media_playlist_name.read(cx).focus_handle(cx) == *focused
            || inspector.dials.input.read(cx).focus_handle(cx) == *focused
        {
            return on_settings || !self.chrome.inspector_open;
        }
        false
    }

    /// Whether a text field anywhere in the shell owns the keyboard and the
    /// shell-level shortcuts (undo, workspace switching, the settings
    /// toggle, the project file trio) must stand down — the same
    /// [`Self::typing_focus`] set the undo journal guards, minus handles
    /// hidden by collapsed panels or switched pages/tabs.
    fn typing_keeps_the_keyboard(&self, window: &Window, cx: &App) -> bool {
        window.focused(cx).is_some_and(|focused| {
            self.typing_focus(&focused, cx) && !self.typing_handle_is_hidden(&focused, cx)
        })
    }

    /// Ctrl+1…4: the keyboard form of a workspace tab click. The transition
    /// is the tab strip's own [`Self::set_page`] — including leaving an open
    /// Settings page — so the two entry points cannot drift. A focused text
    /// field keeps the shortcut for itself.
    pub(crate) fn switch_workspace_shortcut(
        &mut self,
        page: Page,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.typing_keeps_the_keyboard(window, cx) {
            return;
        }
        self.set_page(page, cx);
    }

    /// Ctrl+,: the gear's click on the keyboard, through the same
    /// [`StudioShell::toggle_settings`] the toolbar drives. A focused text
    /// field keeps the shortcut for itself.
    pub(crate) fn toggle_settings_shortcut(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.typing_keeps_the_keyboard(window, cx) {
            return;
        }
        self.toggle_settings(window, cx);
    }

    /// Keeps Delete/Escape alive on the graph page by restoring canvas focus
    /// when neither an editor nor a keyboard-operable chrome control owns it.
    fn keep_graph_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(
            self.presentation.workspace,
            WorkspaceView::Page(Page::Graph)
        ) || self.graph_view.focus.contains_focused(window, cx)
        {
            return;
        }
        let focused = window.focused(cx);
        let editor_focused = focused.is_some_and(|focused| {
            (self.typing_focus(&focused, cx) && !self.typing_handle_is_hidden(&focused, cx))
                || (self.chrome.inspector_open && {
                    let inspector = self.inspector.read(cx);
                    inspector.rename_focus == focused || inspector.section_focus.contains(&focused)
                })
        });
        if !editor_focused && !self.plugin_scan_focused(window, cx) {
            window.focus(&self.graph_view.focus, cx);
        }
    }

    /// Keeps shell-level shortcuts (`Ctrl+1…4`, `Ctrl+,`, `Ctrl+S/O`,
    /// `Ctrl+Z/Y`) live on pages without their own page-level focus target
    /// (Mixer, Matrix, Devices). Leaving Graph or Settings unmounts their
    /// focus handles and GPUI drops keystrokes dispatched against an
    /// unmounted handle; returning stale or absent focus to `#studio-shell`
    /// keeps the dispatch chain anchored without disturbing live editors or
    /// keyboard-focused controls on the active page.
    fn keep_shell_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(
            self.presentation.workspace,
            WorkspaceView::Page(Page::Mixer | Page::Matrix | Page::Devices)
        ) {
            return;
        }
        let focused = window.focused(cx);
        let unmounted_page_focus = focused.as_ref().is_some_and(|focused| {
            *focused == self.graph_view.focus
                || *focused == self.settings.editor.focus
                || *focused == self.graph_view.node_search.read(cx).focus_handle(cx)
                || *focused == self.settings.plugins.search.read(cx).focus_handle(cx)
        });
        if unmounted_page_focus {
            window.focus(&self.focus, cx);
            return;
        }
        if self.focus.contains_focused(window, cx) {
            return;
        }
        let editor_focused = focused.is_some_and(|focused| {
            (self.typing_focus(&focused, cx) && !self.typing_handle_is_hidden(&focused, cx))
                || (self.chrome.inspector_open && {
                    let inspector = self.inspector.read(cx);
                    inspector.rename_focus == focused || inspector.section_focus.contains(&focused)
                })
        });
        if !editor_focused && !self.plugin_scan_focused(window, cx) {
            window.focus(&self.focus, cx);
        }
    }

    /// Hands keyboard focus to the page [`Self::set_page`] switched to. A
    /// page switch unmounts the old page's focus handle — an inline editor
    /// still holding window focus included — and GPUI dispatches a stale
    /// handle against the context-less dispatch root, where no `StudioShell`
    /// shortcut matches until the next click. Re-anchoring on the new page's
    /// own handle in the frame after the switch keeps the dispatch chain
    /// inside the shell without guessing from the previous frame's tree.
    fn settle_page_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.page_focus_pending {
            return;
        }
        self.page_focus_pending = false;
        if let WorkspaceView::Page(page) = self.presentation.workspace {
            let target = match page {
                Page::Graph => &self.graph_view.focus,
                Page::Mixer => &self.mixer.focus,
                Page::Matrix => &self.matrix.focus,
                Page::Devices => &self.focus,
            };
            window.focus(target, cx);
        }
    }
}
