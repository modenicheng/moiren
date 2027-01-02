//! Standalone GPUI view entity for the cross-page right-hand inspector.
//!
//! `InspectorView` owns the inspector's editors, rotary dial state, hot meter
//! and plot layers, scroll handle, section disclosure state, cached panel
//! host (`PanelHost<InspectorPanel>`), and two-step destructive confirmation
//! state. Its `Render` implementation draws the spring-animated width sleeve,
//! splices the cached panel (preserving Design 17 Tier C caching), overlays
//! the vertical scrollbar and hot layers, and mounts the right-edge collapse
//! handle.

use std::time::{Duration, Instant};

use super::*;
use crate::ui::pages::{devices, matrix};
use crate::ui::shared_frame::SharedFrame;
use crate::ui::shell::hot::{HotLayerView, HotSurface, MeterTracks};
use crate::ui::shell::panel::{CachedPanel, PanelHost, PublishRef};
use crate::ui::shell::sidebar::{self, Side};
use crate::ui::widgets::overlay_scrollbar::overlay_scrollbar;
use crate::ui::widgets::smooth_scroll::SmoothScroll;
use gpui_kit::base::ScrollbarAxis;

/// The inspector panel behind a [`PanelHost`]: rebuilt only when its inputs
/// changed — the published snapshot, the selection, the active page, the
/// active editing session, and the graph/library mode flags.
pub(crate) struct InspectorPanel;

#[derive(PartialEq)]
pub(crate) struct InspectorKey {
    snapshot: PublishRef<crate::service::AppSnapshot>,
    selected_node: Option<moiren_core::graph::NodeId>,
    eq_selection: Option<(moiren_core::graph::NodeId, u8)>,
    eq_shape_menu: Option<moiren_core::graph::NodeId>,
    eq_expanded: Option<moiren_core::graph::NodeId>,
    eq_db_range: super::eq_editor::EqDbRange,
    spectrum_options: crate::ui::monitoring::SpectrumViewOptions,
    selected_route: Option<(moiren_core::graph::PortId, moiren_core::graph::PortId)>,
    selected_port: Option<moiren_core::graph::PortId>,
    page: Page,
    device_tab: devices::DeviceTab,
    selected_device: Option<String>,
    selected_export: Option<moiren_engine::node::VirtualEndpointId>,
    device_revision: u64,
    buffer_probe_revision: u64,
    saving_audio: bool,
    pending_request: bool,
    observation: Option<crate::ui::monitoring::ObservationSnapshot>,
    node_name_editing: Option<moiren_core::graph::NodeId>,
    media_playlist_editing: Option<(moiren_core::graph::NodeId, u64)>,
    media_playlist_name_invalid: bool,
    media_clear_confirm: Option<(moiren_core::graph::NodeId, u64)>,
    danger: Option<DangerTarget>,
    media_import_dialog: bool,
    editing_dial: Option<super::dials::Dial>,
    refused_dial: Option<SharedString>,
    editing_value: Option<moiren_core::graph::NodeId>,
    editing_balance: Option<moiren_core::graph::NodeId>,
    editing_node_gain: Option<moiren_core::graph::NodeId>,
    editing_node_pan: Option<moiren_core::graph::NodeId>,
    editing_send: Option<moiren_core::graph::EdgeId>,
    refused_entry: Option<SharedString>,
    compact: bool,
    collapsed_sections: u16,
    recording_directory: Option<std::path::PathBuf>,
    recording_format: crate::service::RecordingFormat,
    recording_mp3: moiren_recorder::Mp3Encoding,
    recording_flac: moiren_recorder::FlacEncoding,
    library_replace_target: Option<moiren_core::graph::NodeId>,
    plugin_import_pending: bool,
    plugin_request_pending: bool,
    plugin_dispatch_error: Option<crate::service::DispatchError>,
    plugin_dialog_error: Option<String>,
    inspector_scroll: Pixels,
    override_scroll: Pixels,
}

pub(crate) type InspectorPanelHost = PanelHost<InspectorPanel>;

impl CachedPanel for InspectorPanel {
    type Owner = StudioShell;
    type Key = InspectorKey;

    fn key(&self, shell: &Self::Owner, cx: &App) -> Self::Key {
        let state = shell.state.read(cx);
        let inspector = shell.inspector.read(cx);
        Self::Key {
            snapshot: PublishRef::new(std::sync::Arc::clone(&state.snapshot)),
            selected_node: shell.selection.node,
            eq_selection: inspector.dials.eq_selection,
            eq_shape_menu: inspector.dials.eq_shape_menu,
            eq_expanded: inspector.dials.eq_expanded,
            eq_db_range: inspector.dials.eq_db_range,
            spectrum_options: state.node_spectra.options(),
            selected_route: shell.selection.route,
            selected_port: shell.selection.port,
            page: shell.presentation.page(),
            device_tab: shell.devices.device_tab,
            selected_device: shell.devices.selected_device.clone(),
            selected_export: shell.devices.selected_export,
            device_revision: shell.settings.editor.device.revision,
            buffer_probe_revision: shell.settings.editor.buffer_probe.revision(),
            saving_audio: shell.settings.editor.busy(),
            pending_request: state.pending_request,
            observation: inspector.observation.clone(),
            node_name_editing: inspector.node_name_editing,
            media_playlist_editing: inspector.media_playlist_editing,
            media_playlist_name_invalid: inspector.media_playlist_name_invalid,
            media_clear_confirm: shell
                .graph_view
                .media_clear_confirm
                .map(|confirm| confirm.target()),
            danger: inspector.danger.map(|armed| armed.target),
            media_import_dialog: shell.graph_view.media_import_dialog,
            editing_dial: inspector.dials.editing,
            refused_dial: inspector.dials.refused.clone(),
            editing_value: shell
                .mixer
                .presentation
                .fader_editor(crate::ui::editors::EditSurface::Inspector),
            editing_balance: shell
                .mixer
                .presentation
                .balance_editor(crate::ui::editors::EditSurface::Inspector),
            editing_node_gain: shell.mixer.presentation.editing_node_gain,
            editing_node_pan: shell.mixer.presentation.editing_node_pan,
            editing_send: shell.mixer.presentation.editing_send,
            refused_entry: shell.mixer.presentation.refused_entry.clone(),
            compact: shell.chrome.compact,
            collapsed_sections: inspector.collapsed_sections,
            recording_directory: shell.preferences.values.recording_directory.clone(),
            recording_format: shell.recording_format(),
            recording_mp3: shell.recording_mp3(),
            recording_flac: shell.recording_flac(),
            library_replace_target: shell.library.replace_target,
            plugin_import_pending: shell.plugin_import_pending(cx),
            plugin_request_pending: shell.plugin_scan_action_pending(cx),
            plugin_dispatch_error: shell.settings.plugins.dispatch_error.clone(),
            plugin_dialog_error: shell.settings.plugins.dialog_error.clone(),
            inspector_scroll: inspector.scroll.offset().y,
            override_scroll: shell.devices.device_override_scroll.offset().y,
        }
    }

    fn render(
        &self,
        shell: &mut Self::Owner,
        _window: &mut Window,
        cx: &mut Context<Self::Owner>,
    ) -> AnyElement {
        // The inspector's canvases register their meter tracks and plot
        // plates during this same layout pass; stale placements must not
        // survive a rebuild.
        {
            let inspector = shell.inspector.read(cx);
            inspector.meters.reset();
            inspector.plots.reset();
        }
        #[cfg(feature = "gpui-test")]
        {
            shell.trace.borrow_mut().inspector_renders += 1;
        }
        page_inspector(shell, cx)
    }

    fn observe_nested(
        &self,
        owner: &Entity<Self::Owner>,
        cx: &mut Context<PanelHost<Self>>,
    ) -> Vec<Subscription> {
        // Readout and rotary state are owned outside the cached panel. Their
        // local edits still need to repaint before the service echoes them.
        let (inputs, sliders) = owner.read_with(cx, |shell, cx| {
            let mut sliders = Vec::new();
            sliders.extend(
                shell
                    .mixer
                    .presentation
                    .inspector_faders
                    .values()
                    .map(|slot| slot.state.clone()),
            );
            sliders.extend(
                shell
                    .inspector
                    .read(cx)
                    .dials
                    .slots
                    .values()
                    .map(|slot| slot.state.clone()),
            );
            (shell.text_input_entities(cx), sliders)
        });
        let mut subscriptions: Vec<Subscription> = inputs
            .into_iter()
            .map(|input| cx.observe(&input, |host, _, cx| host.notify_nested(cx)))
            .collect();
        subscriptions.extend(
            sliders
                .into_iter()
                .map(|slider| cx.observe(&slider, |host, _, cx| host.notify_nested(cx))),
        );
        subscriptions
    }
}

/// The sidebar inspector's hot surface: live vertical meter bars over the
/// inspector panel, painting from the tracks the inspector's canvases
/// register and the shared observations.
pub(crate) struct InspectorMeters {
    shell: WeakEntity<StudioShell>,
    geometry: SharedFrame<MeterTracks>,
    painted_tracks: std::cell::Cell<usize>,
}

impl InspectorMeters {
    pub(crate) fn new(shell: WeakEntity<StudioShell>, geometry: SharedFrame<MeterTracks>) -> Self {
        Self {
            shell,
            geometry,
            painted_tracks: std::cell::Cell::new(0),
        }
    }

    #[cfg(all(test, feature = "gpui-test"))]
    pub(crate) fn registered_tracks(&self) -> usize {
        self.geometry.read().map_or(0, |frame| frame.iter().count())
    }

    #[cfg(all(test, feature = "gpui-test"))]
    pub(crate) fn painted_tracks(&self) -> usize {
        self.painted_tracks.get()
    }
}

pub(crate) type InspectorMeterLayer = HotLayerView<InspectorMeters>;
pub(crate) type InspectorMeterFrame = SharedFrame<MeterTracks>;

impl HotSurface for InspectorMeters {
    type Frame = MeterTracks;

    fn pump(&mut self, _: &mut Window, cx: &mut App) -> bool {
        // Graph and Mixer own the window's frame loop through their page meter
        // layers. Matrix mounts no page-level meter surface, so the inspector
        // meter layer pumps when Matrix is showing a live node inspector.
        let Some(shell) = self.shell.upgrade() else {
            return false;
        };
        shell.update(cx, |shell, cx| {
            if shell.presentation.workspace != crate::ui::WorkspaceView::Page(Page::Matrix)
                || !shell.chrome.inspector_open
                || shell.selection.node.is_none()
                || shell.selection.route.is_some()
            {
                return false;
            }
            if shell.pump_meters(cx) {
                cx.notify();
            }
            shell.frames_wanted(cx)
        })
    }

    fn frame(&self) -> &SharedFrame<MeterTracks> {
        &self.geometry
    }

    fn paint(
        &self,
        frame: &MeterTracks,
        _layer: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(shell) = self.shell.upgrade() else {
            return;
        };
        shell.update(cx, |shell, cx| {
            for (id, bounds, mask) in frame.iter() {
                let state = shell.state.read(cx);
                let channels = state
                    .snapshot
                    .graph
                    .graph
                    .get_node(id)
                    .map_or(1, |node| node.channels());
                let meters = &state.node_meters;
                window.with_content_mask(Some(mask), |window| {
                    crate::ui::widgets::meters::paint_channel_tracks(
                        bounds,
                        meters.channel_levels(id),
                        channels,
                        meters.channel_clips(id),
                        window,
                    );
                });
                self.painted_tracks.set(self.painted_tracks.get() + 1);
            }
        });
    }
}

#[derive(Clone, Copy)]
pub(crate) enum InspectorSection {
    ChannelStrip,
    NodeParameters,
    /// The dynamics processors' sidechain detector front end (design 27,
    /// S3c-3): source, audition, filters and link for Compressor, Gate,
    /// Expander and Limiter. Open by default; the Ducker keeps its own
    /// controls in [`Self::DuckerAdvanced`].
    Sidechain,
    DuckerAdvanced,
    RuntimeObservation,
    Ports,
    RouteEndpoints,
    Send,
    RequestedSettings,
    DeviceUsers,
}

impl InspectorSection {
    pub(crate) const COUNT: usize = Self::DeviceUsers as usize + 1;

    pub(crate) fn trigger_id(self) -> &'static str {
        match self {
            Self::ChannelStrip => "inspector-channel-strip-toggle",
            Self::NodeParameters => "inspector-node-parameters-toggle",
            Self::Sidechain => "inspector-sidechain-toggle",
            Self::DuckerAdvanced => "inspector-ducker-advanced-toggle",
            Self::RuntimeObservation => "inspector-observation-toggle",
            Self::Ports => "inspector-ports-toggle",
            Self::RouteEndpoints => "inspector-route-endpoints-toggle",
            Self::Send => "inspector-send-toggle",
            Self::RequestedSettings => "inspector-requested-settings-toggle",
            Self::DeviceUsers => "inspector-device-users-toggle",
        }
    }

    pub(crate) fn icon(self) -> ActionIcon {
        match self {
            Self::ChannelStrip => ActionIcon::Sliders,
            Self::NodeParameters => ActionIcon::Adjustments,
            Self::Sidechain => ActionIcon::Wave,
            Self::RuntimeObservation => ActionIcon::Activity,
            Self::Ports => ActionIcon::Plug,
            Self::RouteEndpoints => ActionIcon::Matrix,
            Self::Send => ActionIcon::ArrowRight,
            Self::DuckerAdvanced | Self::RequestedSettings => ActionIcon::Settings,
            Self::DeviceUsers => ActionIcon::Users,
        }
    }
}

/// One destructive inspector action's exact target: the node a delete would
/// remove, or the route a disconnect would cut.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DangerTarget {
    DeleteNode(moiren_core::graph::NodeId),
    DisconnectRoute(moiren_core::graph::PortId, moiren_core::graph::PortId),
}

pub(crate) const DANGER_DEAD_ZONE: Duration = Duration::from_millis(800);
pub(crate) const DANGER_PATIENCE: Duration = Duration::from_secs(3);

/// Two-step destructive confirmation state shared by the inspector's
/// delete/disconnect actions and the media playlist's clear action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DangerConfirm<T> {
    pub(crate) target: T,
    pub(crate) armed_at: Instant,
}

impl<T: Copy + Eq> DangerConfirm<T> {
    /// Whether the arming has outlived [`DANGER_PATIENCE`] at `now`: an
    /// expired arming counts as no confirmation at all.
    pub(crate) fn expired(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.armed_at) >= DANGER_PATIENCE
    }

    /// Pure verdict for a press on `target` at `now`: a foreign or expired
    /// confirmation re-arms, a live one waits out [`DANGER_DEAD_ZONE`] before
    /// confirming.
    pub(crate) fn press(armed: Option<Self>, target: T, now: Instant) -> DangerPress {
        let Some(armed) = armed.filter(|armed| !armed.expired(now)) else {
            return DangerPress::Arm;
        };
        if armed.target != target {
            return DangerPress::Arm;
        }
        if now.saturating_duration_since(armed.armed_at) < DANGER_DEAD_ZONE {
            return DangerPress::DeadZone;
        }
        DangerPress::Confirm
    }
}

pub(crate) type ArmedDanger = DangerConfirm<DangerTarget>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DangerPress {
    Arm,
    DeadZone,
    Confirm,
}

pub(crate) fn danger_press(
    armed: Option<ArmedDanger>,
    target: DangerTarget,
    now: Instant,
) -> DangerPress {
    DangerConfirm::press(armed, target, now)
}

impl StudioShell {
    /// Whether `target` is wearing its confirming face right now: the arming
    /// names it and has not expired.
    pub(crate) fn danger_armed(&self, target: DangerTarget, cx: &App) -> bool {
        self.inspector
            .read(cx)
            .danger
            .is_some_and(|armed| armed.target == target && !armed.expired(Instant::now()))
    }

    /// One press on a destructive action, shared by the node inspector's
    /// delete and the connection inspector's disconnect.
    pub(crate) fn press_danger(&mut self, target: DangerTarget, cx: &mut Context<Self>) -> bool {
        let current = self.inspector.read(cx).danger;
        match danger_press(current, target, Instant::now()) {
            DangerPress::DeadZone => false,
            DangerPress::Arm => {
                self.arm_danger(target, cx);
                false
            }
            DangerPress::Confirm => {
                self.inspector.update(cx, |inspector, _| {
                    inspector.danger = None;
                });
                cx.notify();
                true
            }
        }
    }

    fn arm_danger(&mut self, target: DangerTarget, cx: &mut Context<Self>) {
        let armed = ArmedDanger {
            target,
            armed_at: Instant::now(),
        };
        self.inspector.update(cx, |inspector, _| {
            inspector.danger = Some(armed);
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(DANGER_PATIENCE).await;
            let _ = this.update(cx, |shell, cx| {
                let cleared = shell.inspector.update(cx, |inspector, _| {
                    if inspector.danger == Some(armed) {
                        inspector.danger = None;
                        true
                    } else {
                        false
                    }
                });
                if cleared {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Render-time reconciliation (called from [`Self::sync_presentation`]).
    pub(crate) fn sync_danger(&mut self, cx: &mut Context<Self>) {
        let Some(armed) = self.inspector.read(cx).danger else {
            return;
        };
        if armed.expired(Instant::now()) {
            self.inspector.update(cx, |inspector, _| {
                inspector.danger = None;
            });
            return;
        }
        let state = self.state.read(cx);
        let graph = &state.snapshot.graph.graph;
        let live = match armed.target {
            DangerTarget::DeleteNode(id) => {
                self.selection.node == Some(id) && graph.get_node(id).is_ok()
            }
            DangerTarget::DisconnectRoute(source, destination) => {
                self.selection.route == Some((source, destination))
                    && graph
                        .edges()
                        .iter()
                        .any(|edge| edge.src_port() == source && edge.dst_port() == destination)
            }
        };
        if !live {
            self.inspector.update(cx, |inspector, _| {
                inspector.danger = None;
            });
        }
    }
}

/// Standalone GPUI view entity for the cross-page right-hand inspector column.
pub(crate) struct InspectorView {
    shell: WeakEntity<StudioShell>,
    pub(crate) node_name: Entity<component::input::InputState>,
    pub(crate) rename_focus: FocusHandle,
    pub(crate) node_name_editing: Option<moiren_core::graph::NodeId>,
    pub(crate) media_playlist_name: Entity<component::input::InputState>,
    pub(crate) media_playlist_editing: Option<(moiren_core::graph::NodeId, u64)>,
    pub(crate) media_playlist_name_invalid: bool,
    pub(crate) dials: super::dials::InspectorDials,
    pub(crate) meters: InspectorMeterFrame,
    pub(crate) meter_layer: Entity<InspectorMeterLayer>,
    pub(crate) plots: super::InspectorPlotFrame,
    pub(crate) plot_layer: Entity<super::InspectorPlotLayer>,
    pub(crate) scroll: ScrollHandle,
    pub(crate) panel: Entity<InspectorPanelHost>,
    pub(crate) collapsed_sections: u16,
    pub(crate) section_focus: [FocusHandle; InspectorSection::COUNT],
    pub(crate) observation: Option<crate::ui::monitoring::ObservationSnapshot>,
    pub(crate) observation_sampled: Option<(moiren_core::graph::NodeId, std::time::Instant)>,
    pub(crate) danger: Option<DangerConfirm<DangerTarget>>,
}

impl InspectorView {
    pub(crate) fn new(
        shell: Entity<StudioShell>,
        node_name: Entity<component::input::InputState>,
        media_playlist_name: Entity<component::input::InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let weak_shell = shell.downgrade();
        let meters = InspectorMeterFrame::default();
        let meter_layer = cx.new(|_| {
            InspectorMeterLayer::new(std::rc::Rc::new(std::cell::RefCell::new(
                InspectorMeters::new(weak_shell.clone(), meters.clone()),
            )))
        });
        let plots = super::InspectorPlotFrame::default();
        let plot_layer = cx.new(|_| {
            super::InspectorPlotLayer::new(std::rc::Rc::new(std::cell::RefCell::new(
                super::InspectorPlots::new(weak_shell.clone(), plots.clone()),
            )))
        });
        let panel = cx.new(|cx| InspectorPanelHost::new(InspectorPanel, shell, cx));
        Self {
            shell: weak_shell.clone(),
            node_name,
            rename_focus: cx.focus_handle(),
            node_name_editing: None,
            media_playlist_name,
            media_playlist_editing: None,
            media_playlist_name_invalid: false,
            dials: super::dials::InspectorDials::new(weak_shell.clone(), window, cx),
            meters,
            meter_layer,
            plots,
            plot_layer,
            scroll: ScrollHandle::new(),
            panel,
            collapsed_sections: 1 << InspectorSection::DuckerAdvanced as u8,
            section_focus: std::array::from_fn(|_| cx.focus_handle()),
            observation: None,
            observation_sampled: None,
            danger: None,
        }
    }

    pub(crate) fn section_open(&self, section: InspectorSection) -> bool {
        self.collapsed_sections & (1 << section as u8) == 0
    }

    pub(crate) fn toggle_section(&mut self, section: InspectorSection) {
        self.collapsed_sections ^= 1 << section as u8;
    }

    pub(crate) fn section_focus(&self, section: InspectorSection) -> &FocusHandle {
        &self.section_focus[section as usize]
    }
}

impl Render for InspectorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(shell) = self.shell.upgrade() else {
            return div().id("inspector-host").into_any_element();
        };
        let open = shell.read(cx).chrome.inspector_open;
        let width = if self.dials.eq_expanded.is_some() {
            (f32::from(window.viewport_size().width) * 0.48).clamp(theme::INSPECTOR_WIDTH, 760.)
        } else {
            theme::INSPECTOR_WIDTH
        };
        let content = div()
            .relative()
            .size_full()
            .child(
                SmoothScroll::new(
                    "smooth-scroll-inspector-panel",
                    &self.scroll,
                    self.panel
                        .clone()
                        .cached(StyleRefinement::default().size_full())
                        .into_any_element(),
                )
                // The cached panel's host observes the shell, not this view:
                // notify the shell so its scroll key rebuilds the panel.
                .notify_on_frame(shell.entity_id()),
            )
            .child(overlay_scrollbar(
                &self.scroll,
                "scrollbar-inspector-panel",
                ScrollbarAxis::Vertical,
            ))
            .into_any_element();
        div()
            .id("inspector-host")
            .relative()
            .flex_none()
            .h_full()
            .child(sidebar::panel(
                "inspector-panel-width",
                open,
                width,
                content,
            ))
            .child(self.meter_layer.clone())
            .child(self.plot_layer.clone())
            .child(sidebar::edge_handle(
                "inspector-toggle",
                open,
                Side::Right,
                shell,
                None,
            ))
            .into_any_element()
    }
}

/// Inspector content follows the active page; the shell guarantees one
/// consistent host width across all of them.
fn page_inspector(shell: &StudioShell, cx: &Context<StudioShell>) -> AnyElement {
    match shell.presentation.page() {
        Page::Graph | Page::Mixer | Page::Matrix => {
            if shell.selection.route.is_some()
                || (shell.selection.node.is_none() && shell.presentation.page() == Page::Matrix)
            {
                matrix::inspector(shell, cx)
            } else {
                super::inspector(shell, cx)
            }
        }
        Page::Devices => devices::inspector(shell, cx),
    }
}
