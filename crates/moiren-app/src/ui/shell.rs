//! Disposable main window views over the application-owned service projection.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use moiren_engine::meter::signal::ChannelLevel;

pub(crate) use gpui_kit::prelude::*;
pub(crate) use gpui_kit::*;
pub(crate) use moiren_i18n::t;

pub(crate) use super::actions;
pub(crate) use super::monitoring::{ClipLatch, DisplayLevel, MeterDisplay, MeterSubscriptions};
use super::pages::{self, Page, WorkspaceView};
pub(crate) use super::pages::{devices, graph, matrix, mixer, settings};
pub(crate) use super::state::UiState;
pub(crate) use super::theme;
pub(crate) use super::widgets::action_assets::ActionIcon;
pub(crate) use super::widgets::action_assets::{ActionAssets, register_fonts};
pub(crate) use super::widgets::actions::{
    ActionButton, ButtonVariant, ControlSize, Density, IconButton,
};
pub(crate) use super::widgets::navigation::{WindowAction, WindowControlButton, WorkspaceTab};
pub(crate) use crate::service::{AppHandle, AppRequest, ServiceRuntime, SessionPhase};
pub(crate) use pages::graph::graph_canvas::Camera;
// The shared slider/click-to-type editing kernel (private import: shell is a
// consumer, not a forwarding station, for it).
use crate::ui::editors;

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

/// Established immediately after spawn so every construction/event-loop return
/// requests independent exit and waits for worker-owned retirement. No error
/// path can detach a service that still owns audio.
struct OwnedService(Option<ServiceRuntime>);
impl OwnedService {
    fn finish(&mut self) -> anyhow::Result<()> {
        if let Some(service) = self.0.take() {
            service.handle().request_exit();
            service
                .join()
                .map_err(|error| anyhow::anyhow!("service cleanup: {error:?}"))?;
        }
        Ok(())
    }
}
impl Drop for OwnedService {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

pub fn run() -> anyhow::Result<()> {
    // The gpui event loop runs on this thread for the whole process lifetime:
    // its registry row stays for the duration via the held guard.
    let ui_main = moiren_engine::threads::register_thread(
        "moiren-ui-main",
        moiren_engine::threads::ThreadClass::Ui,
    );
    ui_main.enter();
    let (service, startup) = crate::service::start_desktop_service()
        .map_err(|e| anyhow::anyhow!("starting application service: {e:?}"))?;
    let handle = service.handle();
    let mut owned = OwnedService(Some(service));
    let result = run_app(handle, startup);
    let cleanup = owned.finish();
    result.and(cleanup)
}

fn run_app(handle: AppHandle, startup: crate::project::DesktopPreferences) -> anyhow::Result<()> {
    let initial = super::state::initial_snapshot(&handle)?;
    crate::i18n::apply(startup.preferences.language);
    gpui_kit::application()
        .with_assets(ActionAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            register_fonts(cx).expect("register embedded Inter font");
            bind_graph_history_shortcuts(cx);

            let tray = match super::tray::AppTray::new() {
                Ok(tray) => Some(tray),
                Err(error) => {
                    log::warn!(target: "moiren::ui", "Moiren tray unavailable: {error}");
                    None
                }
            };

            let state = cx.new(|_| UiState::new(handle.clone(), initial));
            state.update(cx, |s, _| {
                s.restore_preferences(&startup.preferences);
            });

            let desktop = cx.new(|cx| {
                let mut desktop = desktop::Desktop::new(state, tray, cx);
                desktop.startup = Some(startup);
                desktop
            });
            cx.set_global(desktop::DesktopOwner {
                _desktop: desktop.clone(),
            });
            desktop.update(cx, |desktop, cx| {
                desktop.show_window(cx).expect("failed to open main window");
                desktop.spawn_poll(cx);
            });
            cx.on_action::<actions::Quit>(|_, cx| cx.quit());
            // A terminal Ctrl+C must land on the same graceful path as the
            // in-app quit: the default handler would kill the process before
            // the quit observers flush autosave and the service retires.
            #[cfg(windows)]
            {
                crate::console::install_quit_handler();
                cx.spawn(async move |cx| {
                    crate::console::quit_requested().await;
                    log::info!(target: "moiren::app", "console interrupt: quitting gracefully");
                    cx.update(|cx| cx.quit());
                })
                .detach();
            }
        });
    Ok(())
}

const SHELL_KEY_CONTEXT: &str = "StudioShell";

pub(crate) fn bind_graph_history_shortcuts(cx: &mut App) {
    // Native Input bindings are deeper than the shell's graph shortcuts.
    let history_context = Some("StudioShell && !Input");
    cx.bind_keys([
        KeyBinding::new("ctrl-z", actions::Undo, history_context),
        KeyBinding::new("ctrl-y", actions::Redo, history_context),
        KeyBinding::new("ctrl-shift-z", actions::Redo, history_context),
    ]);
}

/// Root view: toolbar, active page, status bar.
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

/// The control pump's wait between ticks: its timer, cut short as soon as
/// the service publishes past generation `seen` (design 22 D7). The timer
/// still paces the pump's own chores — autosave, the idle meter pump, the
/// tray's focus check — but a snapshot no longer sits in the mailbox for up
/// to a whole tick: an edit's echo reaches the screen on the next frame, so
/// toggles, checkboxes and mirrored controls answer as fast as the service
/// applies the edit. Callers read [`AppHandle::publish_generation`] before
/// each drain and pass it here.
async fn pump_wait(cx: &AsyncApp, handle: &AppHandle, seen: u64, delay: Duration) {
    FirstOf(
        cx.background_executor().timer(delay),
        handle.published_after(seen),
    )
    .await
}

/// Resolves as soon as either future does; the other is dropped with it.
struct FirstOf<A, B>(A, B);

impl<A, B> std::future::Future for FirstOf<A, B>
where
    A: std::future::Future + Unpin,
    B: std::future::Future + Unpin,
{
    type Output = ();

    fn poll(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<()> {
        if std::pin::Pin::new(&mut self.0).poll(cx).is_ready()
            || std::pin::Pin::new(&mut self.1).poll(cx).is_ready()
        {
            std::task::Poll::Ready(())
        } else {
            std::task::Poll::Pending
        }
    }
}

/// How long an application meter goes without a published packet before
/// the row shows `—`. Process loopback publishes one window per ~10 ms
/// native packet, so this is ten missed packets — shorter than the
/// engine's 500 ms because a capture owner that stops publishing has
/// exited or lost its target, not merely gone silent.
const APP_METER_STALE_AFTER: Duration = Duration::from_millis(100);

/// One application row's shared display state: the ballistics-smoothed
/// presentation and the clip lamp's latch, keyed by the row meter's id in
/// [`MeteringInfra::application_displays`]. The latch's lifetime belongs
/// here — it survives the row scrolling out of the viewport and only goes
/// away with the row itself (the pruning rule).
pub(crate) struct ApplicationDisplay {
    pub(crate) display: MeterDisplay,
    pub(crate) clips: ClipLatch,
}

impl Default for ApplicationDisplay {
    fn default() -> Self {
        Self {
            display: MeterDisplay::new(APP_METER_STALE_AFTER),
            clips: ClipLatch::default(),
        }
    }
}

/// What one application row paints this pump: the stereo presentation
/// levels (`None` paints `—`) and the two clip lamps. A fixture row maps
/// its static reading straight into this shape; a live row reads its
/// [`MeterDisplay`]. Comparing these per pump is the row's change signal.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct AppMeterView {
    pub(crate) levels: Option<[DisplayLevel; 2]>,
    pub(crate) clips: [bool; 2],
}

/// The metering infrastructure (design 20 §4): the legacy I/O
/// subscription table, the demand sets the pages' canvases register, the
/// frame-demand arbiter, and the observation-node pair the pump keeps.
pub(crate) struct MeteringInfra {
    pub(crate) meters: MeterSubscriptions,
    pub(crate) node_meter_points:
        std::rc::Rc<std::cell::RefCell<std::collections::BTreeSet<moiren_core::graph::NodeId>>>,
    /// The visible cards that actually paint a spectrum body. Only these
    /// hold a spectrum subscription, so an Eq card keeping its static
    /// response curve never pays for an FFT nobody draws.
    pub(crate) node_spectrum_points:
        std::rc::Rc<std::cell::RefCell<std::collections::BTreeSet<moiren_core::graph::NodeId>>>,
    pub(crate) meter_points: std::rc::Rc<std::cell::Cell<(bool, bool)>>,
    /// One shared display + clip latch per live application row meter,
    /// keyed by the meter's id and pruned to the snapshot's session rows.
    pub(crate) application_displays: BTreeMap<usize, ApplicationDisplay>,
    /// The application rows' last painted projection, in paint order;
    /// capacity is reused across pumps (HC-14).
    pub(crate) application_views: Vec<(usize, AppMeterView)>,
    /// Whether any visible live application row still moves: the
    /// animation-frame demand for the application rows.
    application_motion: bool,
    /// The meter ids this pump saw in the snapshot's session rows, for
    /// pruning [`Self::application_displays`]; sorted and deduplicated in
    /// place so membership is a binary search. Kept across pumps and only
    /// cleared (capacity retained), so the pump allocates nothing (HC-14).
    application_seen: Vec<usize>,
    frame_demand: hot::FrameDemand,
    pub(crate) observation_nodes: Option<(
        crate::service::SessionGeneration,
        moiren_core::graph::NodeId,
        moiren_core::graph::NodeId,
    )>,
}

pub struct StudioShell {
    pub(crate) state: Entity<UiState>,
    pub(crate) chrome: chrome::ShellChrome,
    pub(crate) selection: graph::Selection,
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
    pub(crate) graph_gestures: graph::GraphInteractionState,
    pub(crate) graph_view: graph::page::GraphViewState,
    /// Multi-selection on the graph canvas; `selected_node` is the primary
    /// (last-clicked) member that drives the inspector.
    /// Active rubber-band drag; see [`graph::SelectionDrag`].
    /// The open canvas context menu, over a node or the background.
    /// A right press on the canvas awaiting its release: within the drag
    /// threshold the release opens the context menu, beyond it the stroke
    /// was a pan.
    /// Snap alignment guides for the in-flight card drag; painted by the
    /// canvas layer, cleared when the gesture ends.
    /// The card drag's live world-space offset: painted by the hot layer
    /// during the gesture and committed into `node_positions` at release,
    /// so no pointer report has to rebuild the page. Zero outside a drag.
    /// Active card-knob value drag: node, control, press y, press value.
    pub(crate) matrix: matrix::MatrixPageState,
    /// The inspector column and node library's shell-owned state groups
    /// (design 20 §4). Cached panels' scroll offsets ride the panel keys,
    /// since a cached panel replays baked paint coordinates until its key
    /// changes.
    pub(crate) inspector: sidebar::InspectorState,
    pub(crate) library: sidebar::LibraryState,
    /// The dock pane's own scroll: docked strips key their cached paint on
    /// this offset, so a dock scroll rebuilds them instead of leaving the
    /// main row's stale coordinates on screen.
    pub(crate) mixer: mixer::MixerPageState,
    /// Render/frame instrumentation for the whole window (shell, chrome,
    /// every page), written by ui_capture and the gpui-test assertions.
    /// Lives on the shell because its scope is the window, not the mixer.
    #[cfg(feature = "gpui-test")]
    pub(crate) trace: std::cell::RefCell<performance::MeterTrace>,
    /// The graph canvas's most recent projected frame, shared with the meter
    /// frame's overlay paint. Refreshed by the canvas prepaint on cache
    /// rebuilds; between them the geometry the cached canvas painted stands.
    /// Window rects of the graph page's HUD overlays (editing toolbar,
    /// overview, library handle), registered by the cached panel's probes
    /// and carved out of the meter frame's paint so live bars stay under
    /// them.
    /// The meter frame's copy of the spectrum curve it is painting: the
    /// subscription table cannot stay borrowed across the paint, and a
    /// per-frame allocation would be a wakeup cost of its own.
    /// The canvas card under the pointer, tracked on idle moves for the
    /// fault tooltip the meter frame paints; never part of a panel key.
    /// The mixer strip under the pointer, tracked by the strip's hover
    /// listener for the fault banner the meter frame paints; the graph
    /// field's twin, likewise never part of a panel key.
    /// The endpoint menu hanging off a source/sink card's binding chip.
    /// The fault detail popover hanging off a faulted object's "!" marker
    /// (graph badge, mixer strip badge, status bar summary).
    /// Why this window currently needs display-rate frames (design 17 Tier
    /// H): sources register while active, and the control-side poll is the
    /// complement.
    /// Where the inspector's meter tracks sit; registered by the inspector's
    /// canvases each frame and read by the sidebar hot layer.
    /// Screen-space anchor of an active pan drag (window coordinates).
    /// Left background clicks deselect only on release; a pan keeps selection.
    /// Last selectable-element press (target hash + time) for double-click
    /// detection: single clicks select, double clicks also open the inspector.
    pub(crate) desktop: Option<WeakEntity<desktop::Desktop>>,
    window_state: crate::project::WindowState,
    /// Precision-touchpad subclass state (Windows pointer input). Held for
    /// its Drop: unregisters the Win32 subclass when the shell goes away.
    #[cfg(windows)]
    #[allow(dead_code)]
    pub(crate) touchpad: super::touchpad::TouchpadRegistration,
}

/// The shell's text inputs, assembled together with their subscriptions by
/// [`StudioShell::input_states`].
struct ShellInputs {
    node_search: Entity<component::input::InputState>,
    settings_plugin_search: Entity<component::input::InputState>,
    library_plugin_search: Entity<component::input::InputState>,
    node_name: Entity<component::input::InputState>,
    media_playlist_name: Entity<component::input::InputState>,
}

impl StudioShell {
    pub(crate) fn new(
        state: Entity<UiState>,
        window: &mut Window,
        cx: &mut Context<Self>,
        desktop: Option<WeakEntity<desktop::Desktop>>,
    ) -> Self {
        Self::new_with_startup(state, window, cx, desktop, None)
    }

    fn new_with_startup(
        state: Entity<UiState>,
        window: &mut Window,
        cx: &mut Context<Self>,
        desktop: Option<WeakEntity<desktop::Desktop>>,
        startup: Option<crate::project::DesktopPreferences>,
    ) -> Self {
        crate::ui::theme::install(window, cx);
        #[cfg(windows)]
        let touchpad = {
            let mut registration = super::touchpad::TouchpadRegistration::new();
            // Subclass the Win32 window so touchpad pointer messages reach
            // default processing and Windows keeps recognizing gestures.
            if let Ok(handle) = raw_window_handle::HasWindowHandle::window_handle(window)
                && let raw_window_handle::RawWindowHandle::Win32(win32) = handle.as_raw()
            {
                registration.attach_raw(win32.hwnd.get());
            }
            registration
        };
        // Input-state assembly: the five text inputs and their
        // subscriptions (see `input_states` below).
        let inputs = Self::input_states(window, cx);
        let meters = MeterSubscriptions::new();
        let startup = startup.unwrap_or_else(|| crate::project::DesktopPreferences {
            preferences: crate::project::load_preferences().unwrap_or_default(),
            preferences_path: crate::project::preferences_path().ok(),
            autosave_path: crate::project::autosave_path().ok(),
            recovery: None,
        });
        let mut preferences =
            preferences::PreferenceStore::new(startup.preferences, startup.preferences_path);
        preferences.mirror_plugin_scan_config(&state.read(cx).snapshot.plugin_scan_config);
        let density = match preferences.values.density {
            crate::project::UiDensity::Compact => Density::Compact,
            _ => Density::Comfortable,
        };
        let settings = settings::SettingsEditor::new(&preferences.values, window, cx);
        let export_controls = devices::ExportControls::new(window, cx);
        let mixer_geometry = mixer::page::Geometry::default();
        let graph_canvas_frame = pages::graph::graph_canvas_view::PreparedFrame::default();
        let shell_entity = cx.entity();
        // Meter infrastructure: the mixer/graph/inspector meter layers and
        // their shared frames (see `meter_infra` below).
        let (
            mixer_frame,
            graph_meter_frame,
            inspector_meters,
            inspector_meter_layer,
            plots,
            plot_layer,
        ) = Self::meter_infra(&shell_entity, &mixer_geometry, &graph_canvas_frame, cx);
        // Panel assembly: the page panel hosts and the toolbar/status
        // chrome (see `panel_assembly` below).
        let (
            devices_panel,
            settings_panel,
            inspector_panel,
            library_panel,
            library_rail_panel,
            graph_controls,
            toolbar_chrome,
            status_chrome,
        ) = Self::panel_assembly(&shell_entity, cx);
        let mut shell = Self {
            state,
            metering: MeteringInfra {
                meters,
                node_meter_points: Default::default(),
                node_spectrum_points: Default::default(),
                meter_points: Default::default(),
                application_displays: BTreeMap::new(),
                application_views: Vec::new(),
                application_motion: false,
                application_seen: Vec::new(),
                frame_demand: Default::default(),
                observation_nodes: None,
            },
            chrome: chrome::ShellChrome {
                project_menu: false,
                sidebar_open: true,
                inspector_open: true,
                compact: false,
                density,
                toolbar: toolbar_chrome,
                status: status_chrome,
                plugin_scan_focus: cx.focus_handle(),
                fault_popover: None,
                status_popup: None,
                status_hover_item: None,
                status_hover_panel: false,
                status_wait: None,
                status_timer: None,
                status_window_hovered: false,
                frames: Default::default(),
                perf: Default::default(),
                perf_task: None,
            },
            selection: graph::Selection::default(),
            press: PressTracker::default(),
            settings: settings::SettingsPageState {
                editor: settings,
                menu: None,
                scroll: ScrollHandle::new(),
                panel: settings_panel,
                plugins: settings::PluginSettingsState::new(inputs.settings_plugin_search),
            },
            plugin_actions: Default::default(),
            preferences,
            autosave: autosave::Autosave::new(startup.autosave_path),
            devices: devices::DevicesPageState {
                device_tab: devices::DeviceTab::Outputs,
                selected_device: None,
                export_controls,
                device_list_scroll: ScrollHandle::new(),
                device_override_scroll: ScrollHandle::new(),
                exports_scroll: ScrollHandle::new(),
                panel: devices_panel,
            },
            project_io: project::ProjectIo {
                path: None,
                name: t!("Untitled session").into(),
                message: None,
                startup_recovery: startup.recovery,
                busy: false,
                pending: None,
            },
            #[cfg(feature = "gpui-test")]
            test_page: None,
            presentation: WindowPresentation::default(),
            graph_gestures: graph::GraphInteractionState::default(),
            graph_view: graph::page::GraphViewState {
                camera: Camera::default(),
                text_zoom_settle: None,
                text_pinch_active: false,
                node_positions: Default::default(),
                source_classes: Default::default(),
                focus: cx.focus_handle(),
                context_menu: None,
                binding_menu: None,
                binding_menu_scroll: ScrollHandle::new(),
                playlist_menu: None,
                playlist_menu_scroll: ScrollHandle::new(),
                pending_node_spawn: None,
                node_search: inputs.node_search,
                controls: graph_controls,
                meter_frame: graph_meter_frame,
                canvas_frame: graph_canvas_frame,
                overlays: Default::default(),
                canvas_size: None,
                hovered_node: None,
                application_scroll: Default::default(),
                hovered_application: None,
                media_scroll: Default::default(),
                hovered_media: None,
                media_handle_fade: None,
                media_clear_confirm: None,
                media_drop: None,
                media_tooltip: None,
                media_tooltip_overlay: cx.new(|_| graph::media_tooltip::overlay()),
                spectrum_scratch: Vec::new(),
                world_cache: None,
                #[cfg(feature = "gpui-test")]
                world_builds: 0,
                selected_ids: None,
                selected_wire: None,
                live_readers: None,
                shapes: Default::default(),
                media_import_dialog: false,
            },
            matrix: matrix::MatrixPageState::new(cx.focus_handle()),
            mixer: mixer::MixerPageState::new(mixer_geometry, mixer_frame, cx.focus_handle()),
            #[cfg(feature = "gpui-test")]
            trace: Default::default(),
            inspector: sidebar::InspectorState {
                node_name: inputs.node_name,
                rename_focus: cx.focus_handle(),
                node_name_editing: None,
                media_playlist_name: inputs.media_playlist_name,
                media_playlist_editing: None,
                media_playlist_name_invalid: false,
                dials: pages::inspector_dials::InspectorDials::new(window, cx),
                meters: inspector_meters,
                meter_layer: inspector_meter_layer,
                plots,
                plot_layer,
                scroll: ScrollHandle::new(),
                panel: inspector_panel,
                collapsed_sections: 1 << sidebar::InspectorSection::DuckerAdvanced as u8,
                section_focus: std::array::from_fn(|_| cx.focus_handle()),
                observation: None,
                observation_sampled: None,
                danger: None,
            },
            library: sidebar::LibraryState {
                scroll: ScrollHandle::new(),
                rail_scroll: ScrollHandle::new(),
                panel: library_panel,
                rail_panel: library_rail_panel,
                width: theme::LIBRARY_WIDTH,
                tab: sidebar::LibraryTab::default(),
                plugin_search: inputs.library_plugin_search,
                plugin_format: None,
                plugin_group: sidebar::PluginGroupMode::default(),
                collapsed_groups: Default::default(),
                collapsed_revision: 0,
                selected_plugin: None,
                show_unsupported: false,
                replace_target: None,
                plugin_scroll: UniformListScrollHandle::new(),
            },
            desktop,
            window_state: desktop::capture_window_state(window, Page::Graph),
            #[cfg(windows)]
            touchpad,
        };
        shell.presentation.show();
        let restored = shell
            .state
            .update(cx, |state, _| state.startup_project.take());
        if let Some(document) = restored {
            if let Err(error) = shell.apply_project_presentation(&document, cx) {
                shell.project_io.message = Some(project::ProjectMessage::Persisted(error.into()));
            }
            shell.project_io.path = shell.preferences.values.last_project_path.clone();
        }
        // The restored startup state is already on disk (autosave or project);
        // the first edit, not the launch, owns the first autosave write.
        shell.autosave.stamp = autosave::AutosaveStamp::capture(&shell, cx);
        cx.observe_window_bounds(window, |shell, window, _| {
            if shell.presentation.visible {
                shell.window_state =
                    desktop::capture_window_state(window, shell.presentation.page());
            }
        })
        .detach();
        cx.on_release(|shell, cx| {
            if let Some(desktop) = shell.desktop.clone() {
                let _ = desktop.update(cx, |desktop, cx| desktop.window_released(shell, cx));
            }
        })
        .detach();
        // The platform's visibility reports are the flag's event-fed writer.
        // gpui's cache behind them is refreshed only by the reports the
        // platform delivers, which is why the desktop poll also reconciles
        // the flag against the platform every tick.
        cx.observe_window_visibility(window, |shell, visibility, _, cx| {
            shell.presentation.visible = visibility.is_visible();
            if !visibility.is_visible() {
                shell
                    .metering
                    .meters
                    .update(&shell.state.read(cx).snapshot, false);
            }
            cx.notify();
        })
        .detach();
        // Alt+Tab (or any focus steal) mid-gesture loses the mouse-up, and a
        // grab armed on an inactive window stays armed — a canvas gesture
        // pinned on the frame loop, or a slider drag whose write-back
        // stand-down would outlive the window switch (issue #81). Cancel on
        // deactivation, since the platform will never complete the stroke.
        // Registration fires this once immediately; with no gesture in
        // flight the cancel is a no-op.
        cx.observe_window_activation(window, |shell, window, cx| {
            if !window.is_window_active() {
                shell.cancel_active_gesture(cx);
            }
        })
        .detach();
        // Quit observers run before GPUI drops the windows. Move the latest
        // write into shutdown ownership: it also owns every earlier queued
        // write, and must finish after the shell entity is gone.
        cx.on_app_quit(|shell, cx| {
            shell.sync_plugin_scan_preferences(cx);
            shell
                .preferences
                .quitting
                .store(true, std::sync::atomic::Ordering::Release);
            let pending = shell.preferences.save.take();
            let autosave = shell.autosave_flush(cx);
            async move {
                if let Some(pending) = pending {
                    pending.await;
                }
                if let Some(autosave) = autosave {
                    autosave.await;
                }
            }
        })
        .detach();
        shell
    }

    /// The five shell text inputs and their subscriptions (see
    /// [`ShellInputs`]; extraction only: same constructions, same
    /// subscription side effects, same entity order).
    fn input_states(window: &mut Window, cx: &mut Context<StudioShell>) -> ShellInputs {
        let node_search = cx.new(|cx| {
            component::input::InputState::new(window, cx).placeholder(t!("Search nodes"))
        });
        cx.subscribe(
            &node_search,
            |_, _, _: &component::input::InputEvent, cx| cx.notify(),
        )
        .detach();
        let settings_plugin_search = cx.new(|cx| {
            component::input::InputState::new(window, cx).placeholder(t!("Search plugins"))
        });
        let library_plugin_search = cx.new(|cx| {
            component::input::InputState::new(window, cx).placeholder(t!("Search plugins"))
        });
        cx.subscribe(&library_plugin_search, |shell, _, event, cx| {
            if matches!(event, component::input::InputEvent::Change) {
                shell
                    .library
                    .plugin_scroll
                    .0
                    .borrow()
                    .base_handle
                    .set_offset(point(px(0.), px(0.)));
                cx.notify();
            }
        })
        .detach();
        let node_name = cx.new(|cx| component::input::InputState::new(window, cx));
        cx.subscribe(
            &node_name,
            |shell, _, event: &component::input::InputEvent, cx| {
                match event {
                    component::input::InputEvent::PressEnter { .. } => {
                        shell.confirm_node_rename(cx);
                    }
                    // Clicking elsewhere commits the edit, like the compressor
                    // fields; explicit cancel is the ✗ button.
                    component::input::InputEvent::Blur => shell.confirm_node_rename(cx),
                    _ => {}
                }
            },
        )
        .detach();
        let media_playlist_name = cx.new(|cx| component::input::InputState::new(window, cx));
        cx.subscribe(
            &media_playlist_name,
            |shell, _, event: &component::input::InputEvent, cx| {
                match event {
                    component::input::InputEvent::PressEnter { .. } => {
                        shell.confirm_media_playlist_rename(cx);
                    }
                    // Clicking elsewhere commits the edit like the node
                    // rename; explicit cancel is the ✗ button or Escape.
                    component::input::InputEvent::Blur => {
                        shell.confirm_media_playlist_rename(cx);
                    }
                    _ => {}
                }
            },
        )
        .detach();
        ShellInputs {
            node_search,
            settings_plugin_search,
            library_plugin_search,
            node_name,
            media_playlist_name,
        }
    }

    /// The meter layers shared with the mixer, graph canvas, and inspector
    /// (extraction only: same constructions, same borrow of the shell
    /// entity and the geometry/canvas frames).
    fn meter_infra(
        shell_entity: &Entity<StudioShell>,
        mixer_geometry: &mixer::page::Geometry,
        graph_canvas_frame: &pages::graph::graph_canvas_view::PreparedFrame,
        cx: &mut Context<StudioShell>,
    ) -> (
        Entity<mixer::page::MixerMeterLayer>,
        Entity<graph::page::GraphMeterLayer>,
        sidebar::InspectorMeterFrame,
        Entity<sidebar::InspectorMeterLayer>,
        graph::InspectorPlotFrame,
        Entity<graph::InspectorPlotLayer>,
    ) {
        let mixer_meters = std::rc::Rc::new(std::cell::RefCell::new(
            mixer::page::MixerMeters::new(shell_entity.downgrade(), mixer_geometry.clone()),
        ));
        let mixer_frame = cx.new(|_| mixer::page::MixerMeterLayer::new(mixer_meters));
        let graph_meters = std::rc::Rc::new(std::cell::RefCell::new(
            graph::page::GraphMeters::new(shell_entity.downgrade(), graph_canvas_frame.clone()),
        ));
        let graph_meter_frame = cx.new(|_| graph::page::GraphMeterLayer::new(graph_meters));
        let inspector_meters = sidebar::InspectorMeterFrame::default();
        let inspector_meter_layer = cx.new(|_| {
            sidebar::InspectorMeterLayer::new(std::rc::Rc::new(std::cell::RefCell::new(
                sidebar::InspectorMeters::new(shell_entity.downgrade(), inspector_meters.clone()),
            )))
        });
        let plots = graph::InspectorPlotFrame::default();
        let plot_layer = cx.new(|_| {
            graph::InspectorPlotLayer::new(std::rc::Rc::new(std::cell::RefCell::new(
                graph::InspectorPlots::new(shell_entity.downgrade(), plots.clone()),
            )))
        });
        (
            mixer_frame,
            graph_meter_frame,
            inspector_meters,
            inspector_meter_layer,
            plots,
            plot_layer,
        )
    }

    /// The page panel hosts and the toolbar/status chrome (extraction only:
    /// same constructions, same shell-entity clones).
    #[allow(clippy::type_complexity)]
    fn panel_assembly(
        shell_entity: &Entity<StudioShell>,
        cx: &mut Context<StudioShell>,
    ) -> (
        Entity<devices::DevicesPanelHost>,
        Entity<settings::SettingsPanelHost>,
        Entity<sidebar::InspectorPanelHost>,
        Entity<sidebar::LibraryPanelHost>,
        Entity<sidebar::LibraryRailPanelHost>,
        Entity<graph::page::GraphPanelHost>,
        Entity<chrome::ToolbarChrome>,
        Entity<chrome::StatusbarChrome>,
    ) {
        let devices_panel = cx.new(|cx| {
            devices::DevicesPanelHost::new(devices::DevicesPanel, shell_entity.clone(), cx)
        });
        let settings_panel = cx.new(|cx| {
            settings::SettingsPanelHost::new(settings::SettingsPanel, shell_entity.clone(), cx)
        });
        let inspector_panel = cx.new(|cx| {
            sidebar::InspectorPanelHost::new(sidebar::InspectorPanel, shell_entity.clone(), cx)
        });
        let library_panel = cx.new(|cx| {
            sidebar::LibraryPanelHost::new(sidebar::LibraryPanel, shell_entity.clone(), cx)
        });
        let library_rail_panel = cx.new(|cx| {
            sidebar::LibraryRailPanelHost::new(sidebar::LibraryRailPanel, shell_entity.clone(), cx)
        });
        let graph_controls = cx.new(|child_cx| {
            graph::page::GraphPanelHost::new(
                graph::page::GraphPanel,
                shell_entity.clone(),
                child_cx,
            )
        });
        let toolbar_chrome =
            cx.new(|cx| chrome::ToolbarChrome::new(chrome::ToolbarPanel, shell_entity.clone(), cx));
        let status_chrome = cx.new(|cx| {
            chrome::StatusbarChrome::new(chrome::StatusbarPanel, shell_entity.clone(), cx)
        });
        (
            devices_panel,
            settings_panel,
            inspector_panel,
            library_panel,
            library_rail_panel,
            graph_controls,
            toolbar_chrome,
            status_chrome,
        )
    }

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
    /// layers. Page membership stands in for mounting — the Graph and Mixer
    /// pages are where meter layers exist — because leftover meter demand on
    /// a page with no hot layer must not starve the control-side poll.
    fn frames_eligible(&self, cx: &App) -> bool {
        let snapshot = &self.state.read(cx).snapshot;
        self.presentation.visible
            && matches!(
                self.presentation.workspace,
                WorkspaceView::Page(Page::Graph | Page::Mixer)
            )
            && snapshot.phase == SessionPhase::Running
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
        (self.drag_active() && self.presentation.page() == Page::Graph)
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
        self.presentation.page() == Page::Graph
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
        if self.inspector.dials.eq_expanded.is_some()
            && self.inspector.dials.editing.is_none()
            && self.inspector.dials.eq_drag.is_none()
            && !self.drag_active()
            && !self.chrome.project_menu
            && self.graph_view.context_menu.is_none()
            && self.graph_view.binding_menu.is_none()
            && self.graph_view.playlist_menu.is_none()
        {
            self.inspector.dials.eq_expanded = None;
            cx.notify();
        }
    }

    /// Whether any observed meter still moves: decaying ballistics, a held
    /// peak marker, fresh readings above the scale bottom, or a spectrum
    /// curve still falling toward its floor all keep the display short of
    /// rest.
    fn meters_in_motion(&self, cx: &App) -> bool {
        let state = self.state.read(cx);
        !self.metering.meters.at_rest()
            || !state.node_meters.at_rest()
            || !state.node_spectra.at_rest()
    }

    /// Refresh every meter observation once: reads the latest windows,
    /// advances display ballistics, and reconciles subscriptions with the
    /// current visibility. Called per display frame while
    /// [`Self::frames_wanted`] holds, and from the slower
    /// control-side loops otherwise. Returns whether a display-bearing
    /// reading changed — raw levels, status, or a freshly latched clip;
    /// ballistics motion alone does not, because animation frames (not
    /// notify) carry it.
    pub(super) fn pump_meters(&mut self, cx: &mut Context<Self>) -> bool {
        // A gesture in flight proves the window is interactive even when the
        // platform's visibility flag is stale (a full occlusion followed by
        // a fast alt-tab can leave it false): the meter updates must not
        // blank out mid-drag, or the readings freeze at the publication
        // cadence.
        let visible = self.frames_eligible(cx) || self.drag_active();
        let points = self.metering.meter_points.get();
        // The legacy monitor meters only display where the strip has no node
        // level topic: a managed strip's meter comes from NodeMeters, and
        // the pre-fader capture tap carries signal even when the fader is
        // muted. Subscribing it for a display nobody sees kept the whole
        // page's frame loop armed forever — the Graph page mounts no such
        // probes and stands down, the Mixer page burned a core.
        let (input_shown, output_shown) = self.legacy_meters_shown(cx, points);
        let meter_changed = self.metering.meters.update_points(
            &self.state.read(cx).snapshot,
            visible && input_shown,
            visible && output_shown,
        );
        let application_meter_changed = self.update_application_meters(cx);
        let node_meter_changed = self.update_node_meters(visible, cx);
        // Re-derive the arbiter's meter demand from the fresh ballistics: the
        // loop continues while anything moves, and the control-side poll
        // takes over the moment everything rests.
        self.metering
            .frame_demand
            .set(hot::METER_MOTION, self.meters_in_motion(cx));
        self.sync_drag_demand();
        meter_changed || application_meter_changed || node_meter_changed
    }

    fn application_meters_visible(&self) -> bool {
        self.presentation.visible && self.presentation.workspace == WorkspaceView::Page(Page::Graph)
    }

    /// Refresh the application rows' shared display projection: the visible
    /// live rows are pumped through their [`MeterDisplay`] (fresh window,
    /// ballistics, clip latch), fixture rows project their static reading,
    /// and the display table is pruned to the snapshot's session rows —
    /// visibility-independent, so a scrolled-out row keeps its clip lamp.
    /// Returns whether the projection changed (views, latches, pruning),
    /// the application pump's notify signal. `pub(crate)` for the graph
    /// page tests, which drive the pump directly.
    pub(crate) fn update_application_meters(&mut self, cx: &App) -> bool {
        let visible = self.application_meters_visible();
        let now = Instant::now();
        let preferences = self.preferences.values.meters;
        let metering = &mut self.metering;
        // The views vec persists across pumps (only truncated to this
        // pump's row count below): the slot writes compare against last
        // pump's view, and clearing here would turn every pump into a
        // fresh push — a notify per tick.
        // The seen scratch is cleared here instead: `Vec::clear` keeps its
        // capacity, unlike a `BTreeSet`'s node drop.
        metering.application_seen.clear();
        let mut motion = false;
        let mut changed = false;
        let mut count = 0;
        let snapshot = &self.state.read(cx).snapshot;
        if visible && let Some(frame) = self.graph_view.canvas_frame.read() {
            // Pass one: every meter id the snapshot's session rows carry,
            // whatever the viewport shows. Pruning keys off row membership,
            // never visibility, so a row scrolled out of the viewport keeps
            // its clip lamp until the row itself is gone.
            for node in &frame.world.nodes {
                let Some(device) = node.vad_playback else {
                    continue;
                };
                let Some((_, sessions)) =
                    graph::virtual_apps::sessions(snapshot, device).filter(|(_, sessions)| {
                        Some(sessions.generation) == node.application_generation
                    })
                else {
                    continue;
                };
                for row in &sessions.rows {
                    if let Some(meter) = row.meter.as_ref() {
                        metering.application_seen.push(meter.id());
                    }
                }
            }
            metering.application_seen.sort_unstable();
            metering.application_seen.dedup();
            let viewport = frame.viewport();
            // Pass two: the rows the canvas actually paints, each pumped
            // once.
            for (node, layout) in frame.world.nodes.iter().zip(&frame.nodes) {
                let Some(device) = node.vad_playback else {
                    continue;
                };
                let list = layout.application_list();
                if !list.intersects(&viewport) {
                    continue;
                }
                let Some((_, sessions)) =
                    graph::virtual_apps::sessions(snapshot, device).filter(|(_, sessions)| {
                        Some(sessions.generation) == node.application_generation
                    })
                else {
                    continue;
                };
                let scroll = frame.scroll_for(node);
                let rows = node.application_rows.len();
                for (position, &index) in node.application_rows.iter().enumerate() {
                    let row = layout.application_row(rows, position, scroll);
                    if !row.bounds.intersects(&list) || !row.bounds.intersects(&viewport) {
                        continue;
                    }
                    let Some(meter) = sessions.rows.get(index).and_then(|row| row.meter.as_ref())
                    else {
                        continue;
                    };
                    let id = meter.id();
                    let view = if meter.is_live() {
                        let entry = metering.application_displays.entry(id).or_default();
                        entry.display.set_preferences(preferences);
                        let present = meter.read();
                        match present {
                            Some(window) => {
                                let levels = [
                                    ChannelLevel {
                                        peak: window.levels[0].peak,
                                        rms: window.levels[0].rms,
                                    },
                                    ChannelLevel {
                                        peak: window.levels[1].peak,
                                        rms: window.levels[1].rms,
                                    },
                                ];
                                // The sequence fence lives inside `observe`:
                                // a republished window is refused there, not
                                // double-counted here.
                                entry.display.observe(
                                    window.sequence,
                                    true,
                                    &levels,
                                    window.window,
                                    now,
                                );
                            }
                            None => entry.display.drop_source(),
                        }
                        entry.display.poll(now, present.is_some());
                        // Only a freshly published window may latch a clip —
                        // the node table's rule: observing the persisted
                        // reading between windows would re-latch a manually
                        // reset lamp while the stream stalls.
                        if entry.display.took_window()
                            && let Some(raw) = entry.display.raw_levels()
                        {
                            changed |= entry.clips.observe(raw.len(), |index| raw[index].peak, now);
                        }
                        motion |= !entry.display.at_rest();
                        AppMeterView {
                            levels: entry
                                .display
                                .levels()
                                .and_then(|levels| <&[DisplayLevel; 2]>::try_from(levels).ok())
                                .copied(),
                            clips: [
                                entry.clips.clips().first().copied().unwrap_or(false),
                                entry.clips.clips().get(1).copied().unwrap_or(false),
                            ],
                        }
                    } else {
                        // Fixture: paint the static reading directly and
                        // never enter the display table. Screenshots must be
                        // deterministic, and `from_levels` publishes exactly
                        // one window whose first ingest would only cover a
                        // sliver of the integrator and never rest.
                        meter.read().map_or(
                            AppMeterView {
                                levels: None,
                                clips: [false; 2],
                            },
                            |window| AppMeterView {
                                levels: Some(window.levels.map(|level| DisplayLevel {
                                    bar: level.peak,
                                    marker: level.peak,
                                    rms: level.rms,
                                })),
                                clips: [window.levels[0].clip, window.levels[1].clip],
                            },
                        )
                    };
                    // Slot `count` is this pump's row position: the vec
                    // persists across pumps, so the write compares against
                    // last pump's view in the same slot (HC-14: capacity
                    // reused, no per-pump clear).
                    if let Some(existing) = metering.application_views.get_mut(count) {
                        changed |= existing.1 != view;
                        *existing = (id, view);
                    } else {
                        metering.application_views.push((id, view));
                        changed = true;
                    }
                    count += 1;
                }
            }
            // Prune the displays whose meter left the snapshot's session
            // rows (the seen set above covers hidden rows too). A changed
            // latch set is a display-bearing change like any other.
            let before = metering.application_displays.len();
            metering
                .application_displays
                .retain(|id, _| metering.application_seen.binary_search(id).is_ok());
            changed |= metering.application_displays.len() != before;
        }
        changed |= metering.application_views.len() != count;
        metering.application_views.truncate(count);
        metering.application_motion = motion;
        changed
    }

    /// Re-derive the gesture demand source from the in-flight graph
    /// gestures. Called from the pump and at gesture boundaries: the
    /// mouse-down handlers must arm the loop immediately, not at the next
    /// control poll.
    pub(crate) fn sync_drag_demand(&mut self) {
        self.metering
            .frame_demand
            .set(hot::DRAG, self.drag_active());
    }

    /// Whether the legacy input/output monitor meters actually display: their
    /// probe is mounted on screen AND the strip's node level topic is
    /// missing, so the meter paint falls back to the legacy reading. A
    /// managed strip renders from NodeMeters alone.
    fn legacy_meters_shown(&self, cx: &App, points: (bool, bool)) -> (bool, bool) {
        let managed = |id: moiren_core::graph::NodeId| {
            self.state
                .read(cx)
                .snapshot
                .signal_topics
                .node_levels
                .contains_key(&id)
        };
        match self.metering.observation_nodes {
            Some((_, source, sink)) => (points.0 && !managed(source), points.1 && !managed(sink)),
            None => (false, false),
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
        // The canvas tooltip follows the page: nothing is pending across a
        // switch, and the overlay's bubble (or its armed show delay)
        // collapses at once.
        self.graph_view.media_tooltip = None;
        self.graph_view
            .media_tooltip_overlay
            .update(cx, |overlay, cx| overlay.hide(cx));
        // Selecting a tab also leaves the Settings page: the tab strip stays
        // clickable while Settings shows, and a click switches away from it.
        self.presentation.workspace = WorkspaceView::Page(page);
        self.window_state.workspace = desktop::workspace(page);
        self.chrome.project_menu = false;
        #[cfg(feature = "gpui-test")]
        if let Some(cell) = &self.test_page {
            cell.update(cx, |cell, _| cell.page = page);
        }
        cx.notify();
    }

    fn prepare_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_plugin_scan_preferences(cx);
        if self.presentation.visible {
            self.window_state = desktop::capture_window_state(window, self.presentation.page());
        }
        self.presentation.hide_to_tray();
        self.metering
            .meters
            .update(&self.state.read(cx).snapshot, false);
        self.update_node_meters(false, cx);
        if let Some(desktop) = self.desktop.clone() {
            let _ = desktop.update(cx, |desktop, cx| desktop.prepare_close(self, cx));
        }
    }

    fn close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_close(window, cx);
        window.remove_window();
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
#[cfg(feature = "gpui-test")]
pub(crate) mod capture;
pub(crate) mod chrome;
pub(crate) mod desktop;
#[cfg(feature = "gpui-test")]
pub use capture::run_ui_capture;
pub(crate) mod controls;
pub(crate) mod fault_popover;
pub(crate) mod hot;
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
        let compact = f32::from(window.viewport_size().width) < theme::COMPACT_BREAKPOINT;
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
        // A wide EQ is temporary, never a persistent mixer/layout preference.
        if let Some(id) = self.inspector.dials.eq_expanded
            && (!self.chrome.inspector_open
                || self.selection.node != Some(id)
                || !matches!(
                    self.presentation.workspace,
                    WorkspaceView::Page(Page::Graph | Page::Mixer)
                )
                || !self
                    .inspector
                    .section_open(sidebar::InspectorSection::NodeParameters)
                || self.state.read(cx).snapshot.graph.kind_of(id)
                    != Some(moiren_core::graph::NodeKind::Eq))
        {
            self.inspector.dials.eq_expanded = None;
        }
        self.sync_buffer_editor(window, cx);
        let visible =
            window.is_visible() && matches!(self.presentation.page(), Page::Graph | Page::Mixer);
        // Meter pumping lives in the pages' dedicated meter-frame views
        // (Graph and Mixer each own one), so animation frames no longer
        // notify this root. A drawn frame still rebuilds the root element;
        // the cached pages splice instead of re-rendering their contents.
        self.refresh_observation_nodes(cx);
        // Graph and Mixer demand is retained with their cached controls,
        // which re-register on a cache rebuild. Clearing on an ordinary
        // frame would unsubscribe meters that remain visible; other pages
        // hold no meter demand of their own.
        if !matches!(self.presentation.page(), Page::Graph | Page::Mixer) {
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
            .key_context(SHELL_KEY_CONTEXT)
            .when(
                self.inspector.dials.eq_expanded.is_some()
                    || (matches!(
                        self.presentation.workspace,
                        WorkspaceView::Page(Page::Matrix | Page::Mixer)
                    ) && (self.selection.has_any()
                        || self.matrix.is_dragging()
                        || self.mixer.is_dragging())),
                |root| {
                    root.on_key_down(cx.listener(|shell, event: &gpui_kit::KeyDownEvent, _, cx| {
                        if event.keystroke.key == "escape" {
                            if shell.inspector.dials.eq_expanded.is_some() {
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
            .bg(theme::WINDOW_BG)
            .text_color(theme::TEXT)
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
                            Page::Graph => graph::page::mount(self, &cx.entity()),
                            Page::Mixer => mixer::page::page(self, window, cx),
                            Page::Matrix => matrix::page(self, cx),
                            Page::Devices => devices::mount(self, window, cx),
                        })
                        .child(sidebar::inspector_host(self, window, cx)),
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
                .text_input_entities()
                .iter()
                .any(|input| input.read(cx).focus_handle(cx) == *focused)
    }

    /// Every text-input entity the shell renders nested in a cached panel:
    /// the inline node rename, the mixer's click-to-type families, the
    /// inspector rotary editor, and the export drafts. [`Self::typing_focus`]
    /// and the inspector panel's nested observers consume this single walk,
    /// so a new editor family cannot land in one enumeration site and miss
    /// the other (the shared root cause of audit SD-1/SD-2).
    pub(crate) fn text_input_entities(&self) -> Vec<Entity<component::input::InputState>> {
        let mut inputs = vec![
            self.inspector.node_name.clone(),
            self.inspector.media_playlist_name.clone(),
            self.library.plugin_search.clone(),
            self.settings.plugins.search.clone(),
        ];
        inputs.extend(self.mixer.presentation.text_input_entities().cloned());
        inputs.push(self.inspector.dials.input.clone());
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
    fn slider_slots(&self) -> impl Iterator<Item = &editors::SliderSlot> {
        self.mixer
            .presentation
            .faders
            .values()
            .chain(self.mixer.presentation.sends.values())
            .chain(self.mixer.presentation.inspector_faders.values())
            .chain(self.graph_gestures.faders.values())
            .chain(self.inspector.dials.slots.values())
    }

    pub(crate) fn open_plugin_browser_for_replace(
        &mut self,
        node: moiren_core::graph::NodeId,
        cx: &mut Context<Self>,
    ) {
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
    /// [`Self::cancel_active_gesture`] — every lifecycle path that drops
    /// the drag's closing mouse-up (page switch, window deactivation),
    /// where the stuck `dragging` flag would suppress the snapshot
    /// write-back forever (issue #81). Returns whether any drag was in
    /// flight, so the caller can fold that into its notify decision.
    pub(crate) fn cancel_active_drags(&self) -> bool {
        let mut cancelled = false;
        for slot in self.slider_slots() {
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
        if let Some(focused) = window.focused(cx)
            && self.typing_focus(&focused, cx)
        {
            return;
        }
        // Undo outranks an in-flight fader drag (audit SD-7): the drag holds
        // the write-back down, so the undone value would stay invisible until
        // release and the release would then land the stale pointer value
        // over it. Cancelling first reopens the write-back and drops the
        // gesture's tail; moving the pointer again starts a fresh drag.
        self.cancel_active_drags();
        self.state.update(cx, |state, _| {
            state.dispatch(if redo {
                AppRequest::RedoGraph
            } else {
                AppRequest::UndoGraph
            });
        });
        cx.notify();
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
            self.typing_focus(&focused, cx)
                || (self.chrome.inspector_open
                    && (self.inspector.rename_focus == focused
                        || self.inspector.section_focus.contains(&focused)))
        });
        if !editor_focused && !self.plugin_scan_focused(window, cx) {
            window.focus(&self.graph_view.focus, cx);
        }
    }

    pub(crate) fn refresh_observation_nodes(&mut self, cx: &App) {
        use moiren_core::graph::NodeKind;
        let before = self.metering.observation_nodes;
        let snapshot = &self.state.read(cx).snapshot;
        if snapshot.phase != SessionPhase::Running
            || self
                .metering
                .observation_nodes
                .is_some_and(|(generation, _, _)| generation != snapshot.generation)
        {
            self.metering.observation_nodes = None;
        }
        let graph = &snapshot.graph;
        if snapshot.phase == SessionPhase::Running {
            let source = graph
                .node_of_kind(NodeKind::Source)
                .map(|(node, _)| node.id());
            let sink = graph
                .node_of_kind(NodeKind::Sink)
                .map(|(node, _)| node.id());
            self.metering.observation_nodes = source
                .zip(sink)
                .map(|(source, sink)| (snapshot.generation, source, sink));
        }
        if before != self.metering.observation_nodes {
            // The probe flags belonged to the previous owners' canvases,
            // which mount only while eligible. The new owners re-register on
            // their rebuild in this same layout pass — eligibility rides in
            // their strip keys — so clearing here leaves no stale window.
            self.metering.meter_points.set((false, false));
        }
    }
}
