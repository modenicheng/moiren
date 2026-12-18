//! Global side panels. The inspector host on the right is shared by every
//! page, with a temporary wide EQ view; the node-library host on the left belongs to the
//! graph page. Both collapse to a protruding edge handle that flips its
//! chevron, and both animate their width with a spring so pages never see the
//! panel jump between widths.

use super::hot::{HotLayerView, HotSurface, MeterTracks};
use super::*;
use crate::ui::shared_frame::SharedFrame;
use crate::ui::shell::panel::{CachedPanel, PanelHost, PublishRef};
use crate::ui::widgets::overlay_scrollbar::overlay_scrollbar;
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
    spectrum_options: crate::ui::monitoring::SpectrumViewOptions,
    selected_route: Option<(moiren_core::graph::PortId, moiren_core::graph::PortId)>,
    selected_port: Option<moiren_core::graph::PortId>,
    // `page_inspector` switches its whole tree on the active page (graph/mixer
    // node editors vs the matrix router vs the device inspector), so a page
    // switch must rebuild even when a selection rides along unchanged; keyed
    // without it the previous page's inspector froze until the next edit.
    page: Page,
    device_tab: devices::DeviceTab,
    selected_device: Option<String>,
    /// The device-override rows and the save footer render from the same
    /// settings-editor device draft as the Devices page, so the same edit
    /// revision (`Draft::revision`) keys them here — see `DevicesKey`'s
    /// field for why the revision stands in for the draft value.
    device_revision: u64,
    buffer_probe_revision: u64,
    saving_audio: bool,
    pending_request: bool,
    /// The sampled runtime-observation readout (issue #118): the metering
    /// pump stores this on the inspector state and notifies when it
    /// changes — a status transition immediately, the Peak/RMS texts on
    /// the sample cadence — so the cached panel refreshes without
    /// rebuilding at the meter frame rate.
    observation: Option<crate::ui::monitoring::ObservationSnapshot>,
    node_name_editing: Option<moiren_core::graph::NodeId>,
    /// The media playlist row being renamed inline: the node and the
    /// playlist's id. Without this in the key the cached splice would never
    /// rebuild on entering or leaving the editor.
    media_playlist_editing: Option<(moiren_core::graph::NodeId, u64)>,
    /// The last rename attempt failed the service-side name check; the
    /// editor stays open with the length hint under the input.
    media_playlist_name_invalid: bool,
    /// The clear action's shared arming for the selected card and its active
    /// list, as `(node, playlist id)`: the media section paints the confirm
    /// face from it, so arming (from either surface), confirming and the
    /// patience restore each repaint the cached panel exactly once. The
    /// arming time stays out — an expired arming retires through the
    /// patience timer, whose `None` moves this key itself.
    media_clear_confirm: Option<(moiren_core::graph::NodeId, u64)>,
    /// The destructive action waiting on its confirming press (the node
    /// delete and the route disconnect share one two-step confirmation):
    /// the exact target, without the arming time. Arming, confirming and
    /// the patience restore each rebuild the cached panel exactly once; an
    /// expired arming retires through its timer, whose `None` moves the key.
    danger: Option<DangerTarget>,
    /// The media import dialog is in flight: the media section's two import
    /// entries wear their disabled skin from it, so the dialog opening and
    /// closing must reach the cached panel.
    media_import_dialog: bool,
    editing_dial: Option<crate::ui::pages::inspector_dials::Dial>,
    editing_value: Option<moiren_core::graph::NodeId>,
    editing_balance: Option<moiren_core::graph::NodeId>,
    editing_node_gain: Option<moiren_core::graph::NodeId>,
    editing_node_pan: Option<moiren_core::graph::NodeId>,
    editing_send: Option<moiren_core::graph::EdgeId>,
    compact: bool,
    collapsed_sections: u16,
    recording_directory: Option<std::path::PathBuf>,
    recording_format: crate::service::RecordingFormat,
    recording_mp3: moiren_engine::recorder::Mp3Encoding,
    recording_flac: moiren_engine::recorder::FlacEncoding,
    library_replace_target: Option<moiren_core::graph::NodeId>,
    plugin_import_pending: bool,
    plugin_request_pending: bool,
    plugin_dispatch_error: Option<crate::service::DispatchError>,
    plugin_dialog_error: Option<String>,
    /// The panel scrolls inside the cached splice, whose paint bakes
    /// coordinates: the offsets must ride the key or a scroll freezes.
    /// `override_scroll` is the device overrides editor nested in the device
    /// inspector, scrolling apart from the panel itself.
    inspector_scroll: Pixels,
    override_scroll: Pixels,
}

pub(crate) type InspectorPanelHost = PanelHost<InspectorPanel>;

impl CachedPanel for InspectorPanel {
    type Owner = StudioShell;
    type Key = InspectorKey;

    fn key(&self, shell: &Self::Owner, cx: &App) -> Self::Key {
        let state = shell.state.read(cx);
        Self::Key {
            snapshot: PublishRef::new(std::sync::Arc::clone(&state.snapshot)),
            selected_node: shell.selection.node,
            eq_selection: shell.inspector.dials.eq_selection,
            eq_shape_menu: shell.inspector.dials.eq_shape_menu,
            eq_expanded: shell.inspector.dials.eq_expanded,
            spectrum_options: state.node_spectra.options(),
            selected_route: shell.selection.route,
            selected_port: shell.selection.port,
            page: shell.presentation.page(),
            device_tab: shell.devices.device_tab,
            selected_device: shell.devices.selected_device.clone(),
            device_revision: shell.settings.editor.device.revision,
            buffer_probe_revision: shell.settings.editor.buffer_probe.revision(),
            saving_audio: shell.settings.editor.busy(),
            pending_request: state.pending_request,
            observation: shell.inspector.observation.clone(),
            node_name_editing: shell.inspector.node_name_editing,
            media_playlist_editing: shell.inspector.media_playlist_editing,
            media_playlist_name_invalid: shell.inspector.media_playlist_name_invalid,
            media_clear_confirm: shell
                .graph_view
                .media_clear_confirm
                .map(|confirm| confirm.target()),
            danger: shell.inspector.danger.map(|armed| armed.target),
            media_import_dialog: shell.graph_view.media_import_dialog,
            editing_dial: shell.inspector.dials.editing,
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
            compact: shell.chrome.compact,
            collapsed_sections: shell.inspector.collapsed_sections,
            recording_directory: shell.preferences.values.recording_directory.clone(),
            recording_format: shell.recording_format(),
            recording_mp3: shell.recording_mp3(),
            recording_flac: shell.recording_flac(),
            library_replace_target: shell.library.replace_target,
            plugin_import_pending: shell.plugin_import_pending(cx),
            plugin_request_pending: shell.plugin_scan_action_pending(cx),
            plugin_dispatch_error: shell.settings.plugins.dispatch_error.clone(),
            plugin_dialog_error: shell.settings.plugins.dialog_error.clone(),
            inspector_scroll: shell.inspector.scroll.offset().y,
            override_scroll: shell.devices.device_override_scroll.offset().y,
        }
    }

    fn render(
        &self,
        shell: &mut Self::Owner,
        _window: &mut Window,
        cx: &mut Context<Self::Owner>,
    ) -> AnyElement {
        #[cfg(feature = "gpui-test")]
        {
            shell.trace.borrow_mut().inspector_renders += 1;
        }
        page_inspector(shell, cx)
    }

    fn on_rebuild(&self, shell: &mut Self::Owner) {
        // The inspector's canvases register their meter tracks and plot
        // plates during this same layout pass; stale placements must not
        // survive a rebuild.
        shell.inspector.meters.reset();
        shell.inspector.plots.reset();
    }

    fn observe_nested(
        &self,
        owner: &Entity<Self::Owner>,
        cx: &mut Context<PanelHost<Self>>,
    ) -> Vec<Subscription> {
        // Readout and rotary state are owned outside the cached panel. Their
        // local edits still need to repaint before the service echoes them.
        let (inputs, sliders) = owner.read_with(cx, |shell, _| {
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
                    .dials
                    .slots
                    .values()
                    .map(|slot| slot.state.clone()),
            );
            (shell.text_input_entities(), sliders)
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

/// The inspector panel's cached splice, under the pinned bar overlay: the
/// overlay is a sibling of the splice, never inside it — a cached panel
/// replays paint without re-running closures, so a bar inside would freeze
/// and lose its drag target on cache hits.
fn inspector_panel_for(shell: &StudioShell, _window: &Window) -> AnyElement {
    div()
        .relative()
        .size_full()
        .child(
            shell
                .inspector
                .panel
                .clone()
                .cached(StyleRefinement::default().size_full())
                .into_any_element(),
        )
        .child(overlay_scrollbar(
            &shell.inspector.scroll,
            "scrollbar-inspector-panel",
            ScrollbarAxis::Vertical,
        ))
        .into_any_element()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum LibraryTab {
    #[default]
    Nodes,
    Plugins,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum PluginGroupMode {
    #[default]
    Category,
    Vendor,
    Flat,
}

/// The node-library panel behind [`PanelHost`], rebuilt only when its inputs
/// changed.
pub(crate) struct LibraryPanel;

#[derive(PartialEq)]
pub(crate) struct LibraryKey {
    snapshot: PublishRef<crate::service::AppSnapshot>,
    // The session-node list styles each row as selected from this field
    // (graph::library), so a selection change must rebuild the list even when
    // no publish rides along; keyed without it the selected style froze on
    // the previous row until the next snapshot. The rail renders no selection
    // and merely rides along — selection changes are discrete user actions.
    selected_node: Option<moiren_core::graph::NodeId>,
    pending_spawn: bool,
    compact: bool,
    width: f32,
    tab: LibraryTab,
    plugin_search: SharedString,
    plugin_format: Option<moiren_plugins::spec::PluginFormat>,
    plugin_group: PluginGroupMode,
    collapsed_revision: u64,
    selected_plugin: Option<String>,
    show_unsupported: bool,
    replace_target: Option<moiren_core::graph::NodeId>,
    plugin_request_pending: bool,
    plugin_import_pending: bool,
    /// The list scrolls inside its cached splice: offsets ride the key.
    scroll: Pixels,
    plugin_scroll: Pixels,
}

fn library_key(shell: &StudioShell, cx: &App) -> LibraryKey {
    LibraryKey {
        snapshot: PublishRef::new(std::sync::Arc::clone(&shell.state.read(cx).snapshot)),
        selected_node: shell.selection.node,
        pending_spawn: shell.graph_view.pending_node_spawn.is_some(),
        compact: shell.chrome.compact,
        width: shell.library.width,
        tab: shell.library.tab,
        plugin_search: shell.library.plugin_search.read(cx).value(),
        plugin_format: shell.library.plugin_format,
        plugin_group: shell.library.plugin_group,
        collapsed_revision: shell.library.collapsed_revision,
        selected_plugin: shell.library.selected_plugin.clone(),
        show_unsupported: shell.library.show_unsupported,
        replace_target: shell.library.replace_target,
        plugin_request_pending: shell.plugin_scan_action_pending(cx),
        plugin_import_pending: shell.plugin_import_pending(cx),
        scroll: shell.library.scroll.offset().y,
        plugin_scroll: shell
            .library
            .plugin_scroll
            .0
            .borrow()
            .base_handle
            .offset()
            .y,
    }
}

pub(crate) type LibraryPanelHost = PanelHost<LibraryPanel>;

impl CachedPanel for LibraryPanel {
    type Owner = StudioShell;
    type Key = LibraryKey;

    fn key(&self, shell: &Self::Owner, cx: &App) -> Self::Key {
        library_key(shell, cx)
    }

    fn render(
        &self,
        shell: &mut Self::Owner,
        _window: &mut Window,
        cx: &mut Context<Self::Owner>,
    ) -> AnyElement {
        super::graph::library(shell, cx).into_any_element()
    }

    fn observe_nested(
        &self,
        owner: &Entity<Self::Owner>,
        cx: &mut Context<PanelHost<Self>>,
    ) -> Vec<Subscription> {
        let (node_search, plugin_search) = owner.read_with(cx, |shell, _| {
            (
                shell.graph_view.node_search.clone(),
                shell.library.plugin_search.clone(),
            )
        });
        vec![
            cx.observe(&node_search, |host, _, cx| host.notify_nested(cx)),
            cx.observe(&plugin_search, |host, _, cx| host.notify_nested(cx)),
        ]
    }
}

/// The library's icon rail: keeps its own minimal key so browser-only edits
/// don't rebuild the rail.
pub(crate) struct LibraryRailPanel;

#[derive(PartialEq)]
pub(crate) struct LibraryRailKey {
    pending_spawn: bool,
    compact: bool,
    rail_scroll: Pixels,
}

pub(crate) type LibraryRailPanelHost = PanelHost<LibraryRailPanel>;

impl CachedPanel for LibraryRailPanel {
    type Owner = StudioShell;
    type Key = LibraryRailKey;

    fn key(&self, shell: &Self::Owner, _cx: &App) -> Self::Key {
        LibraryRailKey {
            pending_spawn: shell.graph_view.pending_node_spawn.is_some(),
            compact: shell.chrome.compact,
            rail_scroll: shell.library.rail_scroll.offset().y,
        }
    }

    fn render(
        &self,
        shell: &mut Self::Owner,
        _window: &mut Window,
        cx: &mut Context<Self::Owner>,
    ) -> AnyElement {
        super::graph::library_rail(shell, cx).into_any_element()
    }
}

/// The sidebar inspector's hot surface: live vertical meter bars over the
/// inspector panel, painting from the tracks the inspector's canvases
/// register and the shared observations.
pub(crate) struct InspectorMeters {
    shell: WeakEntity<StudioShell>,
    geometry: SharedFrame<MeterTracks>,
    /// How many registered tracks this surface has painted. Test-visible
    /// census: a frame with registered tracks but zero paints means the
    /// layer is not drawing — the inspector's variant of the flyout's
    /// meter-less regression (design 17 hazard 9, audit HY-10).
    painted_tracks: std::cell::Cell<usize>,
}

impl InspectorMeters {
    pub(super) fn new(shell: WeakEntity<StudioShell>, geometry: SharedFrame<MeterTracks>) -> Self {
        Self {
            shell,
            geometry,
            painted_tracks: std::cell::Cell::new(0),
        }
    }

    /// Tracks the inspector's canvases registered for this surface. Empty
    /// means the assembly handed this surface a frame of its own instead of
    /// the panel's: it compiles, runs, and paints nothing forever.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(crate) fn registered_tracks(&self) -> usize {
        self.geometry.read().map_or(0, |frame| frame.iter().count())
    }

    #[cfg(all(test, feature = "gpui-test"))]
    pub(crate) fn painted_tracks(&self) -> usize {
        self.painted_tracks.get()
    }
}

pub(super) type InspectorMeterLayer = HotLayerView<InspectorMeters>;
pub(super) type InspectorMeterFrame = SharedFrame<MeterTracks>;

impl HotSurface for InspectorMeters {
    type Frame = MeterTracks;

    fn pump(&mut self, _: &mut Window, _: &mut App) -> bool {
        // The inspector never sustains its own loop: the page's hot layers
        // own this window's frame demand and their animation frames carry
        // these bars; at rest the control-side poll redraws them.
        false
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

/// Panel motion: quick with a slight, damped overshoot and no wobble.
const PANEL_SPRING: SpringConfig = SpringConfig::new(320., 30., 1.);
const HANDLE_WIDTH: f32 = 18.;
const HANDLE_HEIGHT: f32 = 56.;

/// Right-hand inspector host: page content plus the collapse handle that
/// rides the panel's left edge.
pub(super) fn inspector_host(
    shell: &StudioShell,
    window: &Window,
    cx: &Context<StudioShell>,
) -> Stateful<Div> {
    let this = cx.entity();
    div()
        .id("inspector-host")
        .relative()
        .flex_none()
        .h_full()
        .child(panel(
            "inspector-panel-width",
            shell.chrome.inspector_open,
            if shell.inspector.dials.eq_expanded.is_some() {
                (f32::from(window.viewport_size().width) * 0.48).clamp(theme::INSPECTOR_WIDTH, 760.)
            } else {
                theme::INSPECTOR_WIDTH
            },
            inspector_panel_for(shell, window),
        ))
        .child(shell.inspector.meter_layer.clone())
        .child(shell.inspector.plot_layer.clone())
        .child(edge_handle(
            "inspector-toggle",
            shell.chrome.inspector_open,
            Side::Right,
            this,
            None,
        ))
}

/// Left-hand node-library host for the graph page. The icon rail is the
/// collapsed form: it grows in from zero only while the detail sleeve is
/// closed, so the two springs swap one for the other in the same motion.
#[derive(Clone, Copy)]
pub(crate) enum InspectorSection {
    ChannelStrip,
    NodeParameters,
    DuckerAdvanced,
    RuntimeObservation,
    Ports,
    RouteEndpoints,
    Send,
    RequestedSettings,
    DeviceUsers,
}

impl InspectorSection {
    pub(super) const COUNT: usize = Self::DeviceUsers as usize + 1;

    pub(super) fn trigger_id(self) -> &'static str {
        match self {
            Self::ChannelStrip => "inspector-channel-strip-toggle",
            Self::NodeParameters => "inspector-node-parameters-toggle",
            Self::DuckerAdvanced => "inspector-ducker-advanced-toggle",
            Self::RuntimeObservation => "inspector-observation-toggle",
            Self::Ports => "inspector-ports-toggle",
            Self::RouteEndpoints => "inspector-route-endpoints-toggle",
            Self::Send => "inspector-send-toggle",
            Self::RequestedSettings => "inspector-requested-settings-toggle",
            Self::DeviceUsers => "inspector-device-users-toggle",
        }
    }

    pub(super) fn icon(self) -> ActionIcon {
        match self {
            Self::ChannelStrip => ActionIcon::Sliders,
            Self::NodeParameters => ActionIcon::Adjustments,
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
/// remove, or the route a disconnect would cut. The inspector shows one
/// question at a time, and the question belongs to the object the inspector
/// is currently showing (see [`StudioShell::sync_danger`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DangerTarget {
    DeleteNode(moiren_core::graph::NodeId),
    DisconnectRoute(moiren_core::graph::PortId, moiren_core::graph::PortId),
}

/// How long after arming a press is swallowed whole: no action, and the
/// arming time stands, so patience keeps running from the first press. The
/// values match the media clear action's two-step confirmation (design 28
/// R-10), the repository's settled pattern for costly in-place actions.
pub(crate) const DANGER_DEAD_ZONE: Duration = Duration::from_millis(800);

/// How long an arming waits for its confirming press before the inspector
/// restores the resting face on its own.
pub(crate) const DANGER_PATIENCE: Duration = Duration::from_secs(3);

/// The armed destructive action: its exact target and when the first press
/// armed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ArmedDanger {
    pub(crate) target: DangerTarget,
    pub(crate) armed_at: Instant,
}

impl ArmedDanger {
    /// Whether the arming has outlived [`DANGER_PATIENCE`] at `now`: an
    /// expired arming counts as no confirmation at all.
    pub(crate) fn expired(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.armed_at) >= DANGER_PATIENCE
    }
}

/// What a press on a destructive action does against the confirmation state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DangerPress {
    /// No live arming for this target: the press arms one.
    Arm,
    /// A live arming names this target, but the press falls inside its dead
    /// zone: ignored, the arming time stands.
    DeadZone,
    /// Confirmed: the caller dispatches the edit and drops the state.
    Confirm,
}

/// Pure: the verdict for a press on `target` at `now`. An arming for another
/// target and an expired one both re-arm; a live one for the same target
/// waits out the dead zone before it confirms.
pub(crate) fn danger_press(
    armed: Option<ArmedDanger>,
    target: DangerTarget,
    now: Instant,
) -> DangerPress {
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

impl StudioShell {
    /// Whether `target` is wearing its confirming face right now: the arming
    /// names it and has not expired.
    pub(crate) fn danger_armed(&self, target: DangerTarget) -> bool {
        self.inspector
            .danger
            .is_some_and(|armed| armed.target == target && !armed.expired(Instant::now()))
    }

    /// One press on a destructive action, shared by the node inspector's
    /// delete and the connection inspector's disconnect: the first press
    /// arms the in-place question and reports `false`; a press past the dead
    /// zone on the same target reports `true` so the caller dispatches the
    /// already-undoable edit. A press on another target re-arms instead.
    pub(crate) fn press_danger(&mut self, target: DangerTarget, cx: &mut Context<Self>) -> bool {
        match danger_press(self.inspector.danger, target, Instant::now()) {
            // The dead zone swallows the press whole: no dispatch, no
            // re-arm — patience keeps running from the first press.
            DangerPress::DeadZone => false,
            DangerPress::Arm => {
                self.arm_danger(target, cx);
                false
            }
            DangerPress::Confirm => {
                self.inspector.danger = None;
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
        self.inspector.danger = Some(armed);
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(DANGER_PATIENCE).await;
            let _ = this.update(cx, |shell, cx| {
                if shell.inspector.danger == Some(armed) {
                    shell.inspector.danger = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Render-time reconciliation (called from [`Self::sync_presentation`]):
    /// the question belongs to the object the inspector currently shows, so
    /// a selection switch (including a project load, which clears the
    /// selection), the target leaving the graph, or an expired arming all
    /// retire it. Never notifies: the frame that runs it paints the resting
    /// face, and the cached panel's key drops the target in the same frame.
    pub(crate) fn sync_danger(&mut self, cx: &mut Context<Self>) {
        let Some(armed) = self.inspector.danger else {
            return;
        };
        if armed.expired(Instant::now()) {
            self.inspector.danger = None;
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
            self.inspector.danger = None;
        }
    }
}

/// The inspector column's shell-owned editors, meter layer, scroll and
/// disclosure state. Each section has its own bit, with only advanced controls initially collapsed.
pub(crate) struct InspectorState {
    pub(crate) node_name: Entity<component::input::InputState>,
    pub(crate) rename_focus: FocusHandle,
    /// Node whose label is being edited inline in the inspector.
    pub(crate) node_name_editing: Option<moiren_core::graph::NodeId>,
    /// The inline rename editor for one media playlist row; the same
    /// single input serves every row because only one row edits at a
    /// time.
    pub(crate) media_playlist_name: Entity<component::input::InputState>,
    /// The playlist being renamed: the node and the playlist's id. The id
    /// survives another list being removed mid-edit (the row indexes shift
    /// under it); a list removed itself ends the edit at the next sync.
    pub(crate) media_playlist_editing: Option<(moiren_core::graph::NodeId, u64)>,
    /// The last rename attempt failed the playlist-name check (over the
    /// `MAX_PLAYLIST_NAME` budget or containing NUL); the editor stays
    /// open with the hint under the input until the value is fixed or
    /// the edit is cancelled.
    pub(crate) media_playlist_name_invalid: bool,
    pub(crate) dials: crate::ui::pages::inspector_dials::InspectorDials,
    pub(crate) meters: InspectorMeterFrame,
    pub(crate) meter_layer: Entity<InspectorMeterLayer>,
    /// The plot bounds the cached panel registered this rebuild, painted
    /// live by [`crate::ui::pages::graph::InspectorPlots`]: the cached
    /// panel freezes per-frame paint, so the analyzer trace and response
    /// belong on the layer.
    pub(crate) plots: crate::ui::pages::graph::InspectorPlotFrame,
    pub(crate) plot_layer: Entity<crate::ui::pages::graph::InspectorPlotLayer>,
    pub(crate) scroll: ScrollHandle,
    pub(crate) panel: Entity<InspectorPanelHost>,
    pub(super) collapsed_sections: u16,
    pub(super) section_focus: [FocusHandle; InspectorSection::COUNT],
    /// The selected node's runtime-observation readout as last sampled by
    /// the metering pump (issue #118): rides `InspectorKey` so the cached
    /// panel refreshes when the metering path notifies — immediately on a
    /// status transition, on the sampling cadence for the Peak/RMS texts.
    pub(crate) observation: Option<crate::ui::monitoring::ObservationSnapshot>,
    /// Which node the texts were last sampled for, and when: a different
    /// node (selection change) samples immediately instead of waiting out
    /// the cadence. `None` alongside a `None` observation so the next
    /// demand samples immediately.
    pub(crate) observation_sampled: Option<(moiren_core::graph::NodeId, std::time::Instant)>,
    /// The armed node delete or route disconnect (design 28 R-10's two-step
    /// pattern): the inspector's question belongs to one target until its
    /// patience expires, the selection moves, or the target leaves the
    /// graph.
    pub(crate) danger: Option<ArmedDanger>,
}

impl InspectorState {
    pub(crate) fn section_open(&self, section: InspectorSection) -> bool {
        self.collapsed_sections & (1 << section as u8) == 0
    }

    pub(super) fn toggle_section(&mut self, section: InspectorSection) {
        self.collapsed_sections ^= 1 << section as u8;
    }

    pub(super) fn section_focus(&self, section: InspectorSection) -> &FocusHandle {
        &self.section_focus[section as usize]
    }
}

/// The node library's shell-owned state (design 20 §4): both hosts' scroll
/// containers, browser state, and their cached panel hosts.
pub(crate) struct LibraryState {
    pub(crate) scroll: ScrollHandle,
    pub(crate) rail_scroll: ScrollHandle,
    pub(crate) panel: Entity<LibraryPanelHost>,
    pub(crate) rail_panel: Entity<LibraryRailPanelHost>,
    pub(crate) width: f32,
    pub(crate) tab: LibraryTab,
    pub(crate) plugin_search: Entity<component::input::InputState>,
    pub(crate) plugin_format: Option<moiren_plugins::spec::PluginFormat>,
    pub(crate) plugin_group: PluginGroupMode,
    pub(crate) collapsed_groups: std::collections::BTreeSet<String>,
    pub(crate) collapsed_revision: u64,
    pub(crate) selected_plugin: Option<String>,
    pub(crate) show_unsupported: bool,
    pub(crate) replace_target: Option<moiren_core::graph::NodeId>,
    pub(crate) plugin_scroll: UniformListScrollHandle,
}

struct LibraryResize;
impl gpui_kit::Render for LibraryResize {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui_kit::Empty
    }
}

const LIBRARY_RESIZE_REACH: f32 = 4.;

pub(crate) fn library_host(
    shell: &StudioShell,
    _window: &Window,
    cx: &Context<StudioShell>,
) -> Stateful<Div> {
    let this = cx.entity();
    let host_bounds = std::rc::Rc::new(std::cell::Cell::new(Bounds::<Pixels>::default()));
    let measure_host = host_bounds.clone();
    let resize_shell = this.clone();
    div()
        .id("library-host")
        .relative()
        .flex()
        .flex_none()
        .h_full()
        .child(
            canvas(
                move |bounds, _, _| measure_host.set(bounds),
                |_, _, _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
        .child(panel(
            "library-rail-width",
            !shell.chrome.sidebar_open,
            theme::LIBRARY_RAIL_WIDTH,
            deselecting(
                div()
                    .relative()
                    .size_full()
                    .child(
                        shell
                            .library
                            .rail_panel
                            .clone()
                            .cached(StyleRefinement::default().size_full())
                            .into_any_element(),
                    )
                    .child(overlay_scrollbar(
                        &shell.library.rail_scroll,
                        "scrollbar-library-rail",
                        ScrollbarAxis::Vertical,
                    ))
                    .into_any_element(),
                &this,
            ),
        ))
        .child(panel(
            "library-panel-width",
            shell.chrome.sidebar_open,
            shell.library.width,
            deselecting_in_nodes_tab(
                div()
                    .relative()
                    .size_full()
                    .child(
                        shell
                            .library
                            .panel
                            .clone()
                            .cached(StyleRefinement::default().size_full())
                            .into_any_element(),
                    )
                    .when(shell.library.tab == LibraryTab::Nodes, |d| {
                        d.child(overlay_scrollbar(
                            &shell.library.scroll,
                            "scrollbar-node-library",
                            ScrollbarAxis::Vertical,
                        ))
                    })
                    .into_any_element(),
                &this,
            ),
        ))
        .when(shell.chrome.sidebar_open, |host| {
            host.child(
                div()
                    .id("library-resize")
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right(px(-LIBRARY_RESIZE_REACH))
                    .w(px(LIBRARY_RESIZE_REACH * 2. + 1.))
                    .cursor_ew_resize()
                    .on_drag(LibraryResize, |_, _, _, cx| cx.new(|_| LibraryResize))
                    .on_drag_move(move |event: &DragMoveEvent<LibraryResize>, _, cx| {
                        let host = host_bounds.get();
                        if host.size.width <= px(0.) {
                            return;
                        }
                        let width = f32::from(event.event.position.x - host.left())
                            .clamp(theme::LIBRARY_MIN_WIDTH, theme::LIBRARY_MAX_WIDTH);
                        resize_shell.update(cx, |shell, cx| {
                            shell.library.width = width;
                            cx.notify();
                        });
                    })
                    .gpui_test_observe(),
            )
        })
        .child(edge_handle(
            "library-toggle",
            shell.chrome.sidebar_open,
            Side::Left,
            this,
            // The handle protrudes over the canvas inside the cached panel;
            // the graph meter frame paints around its registered rect.
            Some(
                shell
                    .graph_view
                    .overlays
                    .probe("library-handle")
                    .into_any_element(),
            ),
        ))
}

/// Only clear canvas selection on the Nodes tab (where spawning a node expects
/// the new node to become sole selection). On the Plugins tab, interactions
/// may target an existing selected node (Replace mode) and must keep it intact.
fn deselecting_in_nodes_tab(content: AnyElement, this: &Entity<StudioShell>) -> AnyElement {
    let this = this.clone();
    div()
        .size_full()
        .capture_any_mouse_down(move |event, _, cx| {
            if event.button != MouseButton::Left {
                return;
            }
            this.update(cx, |shell, cx| {
                if shell.library.tab == LibraryTab::Nodes && shell.selection.has_any() {
                    shell.clear_canvas_selection();
                    cx.notify();
                }
            });
        })
        .child(content)
        .into_any_element()
}

enum Side {
    Left,
    Right,
}

/// A press anywhere on the node library — a card about to spawn or be
/// dragged, the collapsed rail, the search — drops the canvas selection,
/// so the node that spawns is the only thing the drag that usually follows
/// can move. Capture phase: the cards' own click and drag handlers must not
/// be able to swallow the press first. The inspector deliberately has no
/// such wrapper: pressing it edits the selection, never clears it.
fn deselecting(content: AnyElement, this: &Entity<StudioShell>) -> AnyElement {
    let this = this.clone();
    div()
        .size_full()
        .capture_any_mouse_down(move |event, _, cx| {
            if event.button != MouseButton::Left {
                return;
            }
            this.update(cx, |shell, cx| {
                if shell.selection.has_any() {
                    shell.clear_canvas_selection();
                    cx.notify();
                }
            });
        })
        .child(content)
        .into_any_element()
}

/// The animated width sleeve. The inner content keeps its full fixed width so
/// text never reflows mid-animation; the sleeve clips it instead.
fn panel(
    spring_id: &'static str,
    open: bool,
    width: f32,
    content: AnyElement,
) -> SpringAnimationElement<Div> {
    div()
        .h_full()
        .overflow_hidden()
        .with_spring(
            spring_id,
            SpringAnimation::new(PANEL_SPRING).to(if open { width } else { 0. }),
            |el, width| el.w(px(width.max(0.))),
        )
        .child(div().w(px(width)).h_full().child(content))
}

/// The protruding tab attached to a panel edge. Collapsed it hugs the page
/// border and points toward the panel; expanded it rides the panel edge and
/// points the other way.
fn edge_handle(
    id: &'static str,
    open: bool,
    side: Side,
    this: Entity<StudioShell>,
    probe: Option<AnyElement>,
) -> impl IntoElement {
    // A left panel's handle sits on its right edge and points with the panel;
    // a right panel's handle mirrors that on its left edge. The attached side
    // stays square; the protruding side rounds off.
    let (handle, icon) = match side {
        Side::Left => (
            div()
                .right(px(-(HANDLE_WIDTH + 2.)))
                .rounded_r(px(theme::RADIUS_MD)),
            if open {
                "icons/chevron-left.svg"
            } else {
                "icons/chevron-right.svg"
            },
        ),
        Side::Right => (
            div()
                .left(px(-(HANDLE_WIDTH + 2.)))
                .rounded_l(px(theme::RADIUS_MD)),
            if open {
                "icons/chevron-right.svg"
            } else {
                "icons/chevron-left.svg"
            },
        ),
    };
    handle
        .id(id)
        .absolute()
        .top(relative(0.5))
        .mt(px(-HANDLE_HEIGHT / 2.))
        .w(px(HANDLE_WIDTH))
        .h(px(HANDLE_HEIGHT))
        .flex()
        .items_center()
        .justify_center()
        .bg(theme::controls::RAISED)
        .border_1()
        .border_color(theme::BORDER_STRONG)
        .text_color(theme::controls::FOCUS)
        .cursor_pointer()
        .hover(|style| style.bg(theme::SURFACE_4))
        .when_some(probe, |handle, probe| handle.child(probe))
        .child(
            component::Icon::default()
                .path(icon)
                .size(px(theme::ICON_SM))
                .text_color(theme::controls::FOCUS),
        )
        .on_click(move |_, _, cx| {
            this.update(cx, |shell, cx| {
                match side {
                    Side::Left => {
                        shell.chrome.sidebar_open = !shell.chrome.sidebar_open;
                        if shell.chrome.compact && shell.chrome.sidebar_open {
                            shell.chrome.inspector_open = false;
                        }
                    }
                    Side::Right => {
                        shell.chrome.inspector_open = !shell.chrome.inspector_open;
                        if shell.chrome.compact {
                            shell.chrome.sidebar_open = false;
                        }
                    }
                }
                cx.notify();
            });
        })
        .gpui_test_observe()
}

/// Inspector content follows the active page; the shell guarantees one
/// consistent host width across all of them.
fn page_inspector(shell: &StudioShell, cx: &Context<StudioShell>) -> AnyElement {
    match shell.presentation.page() {
        // One selection contract across Graph, Mixer, and Matrix: a held
        // route shows the connection inspector, a held node (or port) shows
        // the node inspector, and an empty selection keeps each page's own
        // empty-state copy.
        Page::Graph | Page::Mixer | Page::Matrix => {
            if shell.selection.route.is_some()
                || (shell.selection.node.is_none() && shell.presentation.page() == Page::Matrix)
            {
                matrix::inspector(shell, cx)
            } else {
                graph::inspector(shell, cx)
            }
        }
        Page::Devices => devices::inspector(shell, cx),
    }
}

#[cfg(all(test, feature = "gpui-test"))]
mod tests;
