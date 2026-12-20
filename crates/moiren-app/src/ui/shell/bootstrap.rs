//! Application bootstrap, shell assembly, shutdown, and control-pump wait helper.

use std::collections::BTreeMap;
use std::time::Duration;

use super::*;

/// Established immediately after spawn so every construction/event-loop return
/// requests independent exit and waits for worker-owned retirement. No error
/// path can detach a service that still owns audio.
pub(super) struct OwnedService(pub(super) Option<ServiceRuntime>);
impl OwnedService {
    pub(super) fn finish(&mut self) -> anyhow::Result<()> {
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
    let initial = crate::ui::state::initial_snapshot(&handle)?;
    crate::i18n::apply(startup.preferences.language);
    gpui_kit::application()
        .with_assets(ActionAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            register_fonts(cx).expect("register embedded Inter font");
            bind_graph_history_shortcuts(cx);

            let tray = match crate::ui::tray::AppTray::new() {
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

pub(crate) fn bind_graph_history_shortcuts(cx: &mut App) {
    // Native Input bindings are deeper than the shell's graph shortcuts.
    let history_context = Some("StudioShell && !Input");
    cx.bind_keys([
        KeyBinding::new("ctrl-z", actions::Undo, history_context),
        KeyBinding::new("ctrl-y", actions::Redo, history_context),
        KeyBinding::new("ctrl-shift-z", actions::Redo, history_context),
    ]);
}

/// The control pump's wait between ticks: its timer, cut short as soon as
/// the service publishes past generation `seen` (design 22 D7). The timer
/// still paces the pump's own chores — autosave, the idle meter pump, the
/// tray's focus check — but a snapshot no longer sits in the mailbox for up
/// to a whole tick: an edit's echo reaches the screen on the next frame, so
/// toggles, checkboxes and mirrored controls answer as fast as the service
/// applies the edit. Callers read [`AppHandle::publish_generation`] before
/// each drain and pass it here.
pub(super) async fn pump_wait(cx: &AsyncApp, handle: &AppHandle, seen: u64, delay: Duration) {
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

    pub(super) fn new_with_startup(
        state: Entity<UiState>,
        window: &mut Window,
        cx: &mut Context<Self>,
        desktop: Option<WeakEntity<desktop::Desktop>>,
        startup: Option<crate::project::DesktopPreferences>,
    ) -> Self {
        crate::ui::theme::install(window, cx);
        #[cfg(windows)]
        let touchpad = {
            let mut registration = crate::ui::touchpad::TouchpadRegistration::new();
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
                media_tooltip_overlay: cx.new(|_| graph::media::tooltip::overlay()),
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
                dials: crate::ui::inspector::dials::InspectorDials::new(window, cx),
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
        crate::ui::inspector::InspectorPlotFrame,
        Entity<crate::ui::inspector::InspectorPlotLayer>,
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
        let plots = crate::ui::inspector::InspectorPlotFrame::default();
        let plot_layer = cx.new(|_| {
            crate::ui::inspector::InspectorPlotLayer::new(std::rc::Rc::new(std::cell::RefCell::new(
                crate::ui::inspector::InspectorPlots::new(shell_entity.downgrade(), plots.clone()),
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

    pub(super) fn prepare_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    pub(super) fn close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_close(window, cx);
        window.remove_window();
    }
}
