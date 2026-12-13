//! The Graph page assembly: cached page content behind a [`PanelHost`] and
//! the display-rate meter layer behind a [`HotLayerView`]: the meter canvas
//! is a sibling, never a descendant of the cached subtree — gpui-fast
//! replays a cached panel's paint without re-running its closures, so live
//! bars must be painted by the hot layer at the frame the canvas prepaint
//! published.
use super::graph_canvas_view::{
    ApplicationsPaint, Paint, paint_app_drag, paint_application_status, paint_applications,
    paint_virtual_fader,
};
use super::*;
use crate::service::RecordingPhase;
use crate::ui::pages::graph::graph_canvas::{
    CanvasFrame, MediaControl, MediaPaint, RecordingLayout,
};
use crate::ui::shell::hot::{HotLayerView, HotSurface};
use crate::ui::shell::panel::{ArcSnapshot, CachedPanel, PanelHost, PublishRef};
use std::rc::Rc;

/// The nodes the published snapshot marks as importing: the semantic input
/// both cache keys in this module carry. `CanvasWorld::positioned` projects
/// each media card's `CardMedia.importing` flag from the published import
/// list, and that flag is what makes the hot layer paint the scan's progress
/// line — so the *set* of target nodes must invalidate the page and the
/// world, or a card never starts (or never stops) showing the import.
///
/// Only the identity is keyed, never the counts: `scanned`/`found` advance on
/// every service poll while a scan runs, and the progress line reads them
/// from the snapshot on every frame ([`super::media_live`]). A count in the
/// key would rebuild the whole page per tick for a value the hot layer
/// already reads live. Sorted and deduped because the published list is
/// ordered by state (in-flight first, then the queue) and a node may hold
/// both the in-flight entry and a queued one.
fn importing_nodes(snapshot: &crate::service::AppSnapshot) -> Vec<moiren_core::graph::NodeId> {
    let mut nodes: Vec<_> = snapshot
        .media_imports
        .iter()
        .map(|import| import.node)
        .collect();
    nodes.sort_unstable();
    nodes.dedup();
    nodes
}

/// The Graph page panel behind [`PanelHost`]: the canvas world, library, and
/// editing toolbar, rebuilt only when their semantic key changes.
pub(crate) struct GraphPanel;

/// Only inputs the page content consumes belong in this key. Elapsed time
/// and audio observations must not invalidate it: the shell root still
/// rebuilds on every drawn frame, and those rebuilds must splice this cache
/// instead of re-projecting the graph.
///
/// Gesture in-flights ride the key by identity, never by cursor: a card
/// drag's live offset and a connection drag's cursor change every pointer
/// report, and keying them would rebuild the whole page per display frame
/// (audit A-1). The dragged entities leave the cached canvas at drag start
/// (this key flips) and paint through the hot layer until the drag ends;
/// the offset itself is read at paint time.
#[derive(PartialEq)]
pub(crate) struct ControlsKey {
    graph: ArcSnapshot<crate::service::GraphSnapshot>,
    // The canvas world projects the cards' binding chips from the catalog
    // (`CanvasWorld::positioned`), so a catalog-only republish must rebuild
    // the page even while the graph compares equal; the ArcSnapshot keeps
    // the usual publish on the pointer fast path.
    catalog: ArcSnapshot<crate::service::DeviceCatalog>,
    // The world also names a plugin's extra inputs by the library it was
    // projected against (`ui::ports::input_mark` reads the assigned
    // plugin's bus roles), so a library-only swap must rebuild the page
    // while the graph compares equal. The library's value equality walks
    // its records, and a fresh Arc only ever follows a real swap
    // (`ServiceContext::replace_plugins` keeps the old Arc on a
    // content-equal refresh), so identity keys it.
    plugins: PublishRef<crate::service::PluginLibrary>,
    app_rows: Vec<super::virtual_apps::ApplicationLayoutKey>,
    generation: crate::service::SessionGeneration,
    phase: SessionPhase,
    desired: Option<crate::service::SessionSpec>,
    positions: std::collections::HashMap<moiren_core::graph::NodeId, (f32, f32)>,
    camera: Camera,
    fader_values: super::card_fader::Values,
    text_preview_zoom: Option<f32>,
    canvas: Option<(f32, f32)>,
    selected_nodes: Vec<moiren_core::graph::NodeId>,
    application_scroll: std::collections::BTreeMap<moiren_core::graph::NodeId, f32>,
    media_scroll: std::collections::BTreeMap<moiren_core::graph::NodeId, f32>,
    // The import list reduced to the nodes it marks ([`importing_nodes`]):
    // the canvas projects the cards' `importing` flag from it, so an import
    // starting or finishing on a node must rebuild the page even when the
    // graph compares equal. The scan counts deliberately stay out — they
    // tick per poll and the hot layer reads them from the snapshot.
    importing_nodes: Vec<moiren_core::graph::NodeId>,
    selected_route: Option<(moiren_core::graph::PortId, moiren_core::graph::PortId)>,
    // The connection drag's identity: which port it pulls from and — when
    // it picked an edge up off its input — that input. The cursor moves per
    // frame and paints through the hot layer instead.
    connection_drag: Option<(
        crate::ui::pages::graph::graph_canvas::PortTarget,
        Option<moiren_core::graph::PortId>,
    )>,
    // A card drag is in flight: the cached canvas hides the dragged
    // selection and its wires for the gesture's whole duration (they paint
    // through the hot layer at the live offset), so the flag must flip the
    // key exactly at drag start and end.
    node_drag: bool,
    // A track drag-sort is past its threshold: the cached canvas paints the
    // dragged row's slot empty for the gesture's whole duration (the hot
    // layer paints the ghost), so the gesture's identity — card and row —
    // must flip the key exactly at drag start and end.
    media_drag: Option<(moiren_core::graph::NodeId, usize)>,
    // Snap alignment guides: their world coordinate changes only when the
    // snap target does, so each transition costs one rebuild — not one per
    // pointer report.
    guides: crate::ui::pages::graph::graph_canvas::DragGuides,
    hand_tool: bool,
    sidebar_open: bool,
    compact: bool,
    language: crate::i18n::UiLanguage,
}

impl ControlsKey {
    fn new(shell: &StudioShell, cx: &App) -> Self {
        let snapshot = &shell.state.read(cx).snapshot;
        Self {
            graph: ArcSnapshot::new(snapshot.graph.clone()),
            catalog: ArcSnapshot::new(snapshot.catalog.clone()),
            plugins: PublishRef::new(std::sync::Arc::clone(&snapshot.plugins)),
            app_rows: super::virtual_apps::row_layouts(snapshot),
            generation: snapshot.generation,
            phase: snapshot.phase,
            desired: snapshot.desired.clone(),
            positions: shell.graph_view.node_positions.clone(),
            camera: shell.graph_view.camera,
            fader_values: super::card_fader::leading(shell, cx),
            text_preview_zoom: shell.graph_view.shapes.borrow().preview_zoom,
            canvas: shell.graph_view.canvas_size,
            selected_nodes: shell.selection.nodes.iter().copied().collect(),
            application_scroll: shell.graph_view.application_scroll.snapshot(),
            media_scroll: shell.graph_view.media_scroll.snapshot(),
            importing_nodes: importing_nodes(snapshot),
            selected_route: shell.selection.route,
            connection_drag: shell
                .graph_gestures
                .connection_drag
                .map(|drag| (drag.port, drag.detached.map(|picked| picked.destination))),
            node_drag: shell.graph_gestures.node_drag.is_some(),
            media_drag: shell
                .graph_gestures
                .media
                .as_ref()
                .filter(|gesture| gesture.moved)
                .map(|gesture| (gesture.node, gesture.from)),
            guides: shell.graph_gestures.drag_guides.unwrap_or_default(),
            hand_tool: shell.graph_gestures.hand_tool,
            sidebar_open: shell.chrome.sidebar_open,
            compact: shell.chrome.compact,
            language: shell.preferences.values.language,
        }
    }
}

pub(crate) type GraphPanelHost = PanelHost<GraphPanel>;

impl CachedPanel for GraphPanel {
    type Owner = StudioShell;
    type Key = ControlsKey;

    fn key(&self, shell: &StudioShell, cx: &App) -> Self::Key {
        ControlsKey::new(shell, cx)
    }

    fn render(
        &self,
        shell: &mut StudioShell,
        window: &mut Window,
        cx: &mut Context<StudioShell>,
    ) -> AnyElement {
        #[cfg(feature = "gpui-test")]
        {
            shell.trace.borrow_mut().graph_renders += 1;
        }
        super::page(shell, window, cx)
    }

    fn on_rebuild(&self, shell: &mut StudioShell) {
        // Fresh visibility demand: the canvas prepaint re-registers the
        // nodes its fitted camera shows during this same layout pass.
        shell.metering.meter_points.set((false, false));
        shell.metering.node_meter_points.borrow_mut().clear();
        shell.metering.node_spectrum_points.borrow_mut().clear();
    }

    fn observe_nested(
        &self,
        shell: &Entity<StudioShell>,
        cx: &mut Context<PanelHost<Self>>,
    ) -> Vec<Subscription> {
        // The library's search input is a model entity nested in this cached
        // tree; its notifications cannot invalidate the cached ancestor by
        // themselves, so typing must re-render through an explicit observer.
        let search = shell.read_with(cx, |shell, _| shell.graph_view.node_search.clone());
        vec![cx.observe(&search, |host, _, cx| host.notify_nested(cx))]
    }
}

/// The shell's cached canvas world (audit A-1): `CanvasWorld::positioned`
/// re-projects every card — a dozen heap strings per node, a topology walk,
/// per-edge O(n) lookups, per-card curve sampling — and rebuilds used to pay
/// it on every gesture frame even though pan, zoom and drags change nothing
/// the world contains. The cache holds the last projected world together
/// with everything that could have changed it; a rebuild whose inputs all
/// compare equal reuses the `Arc` and re-projects only the cheap camera
/// layout. Every key input is also a `ControlsKey` input (or the pointer's
/// own detached edge), so a stale reuse cannot happen: whenever the world
/// would differ, the key already forced the rebuild that gets to decide.
pub(crate) struct WorldCache {
    graph: ArcSnapshot<crate::service::GraphSnapshot>,
    catalog: ArcSnapshot<crate::service::DeviceCatalog>,
    // The same input as the page key's `plugins`, for the same reason: the
    // marks a world carries are read against this library.
    plugins: PublishRef<crate::service::PluginLibrary>,
    app_rows: Vec<super::virtual_apps::ApplicationLayoutKey>,
    positions: std::collections::HashMap<moiren_core::graph::NodeId, (f32, f32)>,
    source_classes:
        std::collections::HashMap<moiren_core::graph::NodeId, super::node_catalog::SourceClass>,
    // The page key's `importing_nodes`: the projection reads it back off the
    // snapshot to set each media card's `importing` flag, so the world must
    // be re-projected exactly when that set moves.
    importing_nodes: Vec<moiren_core::graph::NodeId>,
    detached: Option<moiren_core::graph::PortId>,
    locale: crate::i18n::UiLanguage,
    pub(crate) world: std::sync::Arc<crate::ui::pages::graph::graph_canvas::CanvasWorld>,
}

impl WorldCache {
    /// Projects the cache entry for a world built from `snapshot`,
    /// `positions` and `source_classes`; the key fields stay private so a
    /// stale reuse cannot be smuggled past [`Self::matches`].
    pub(crate) fn build(
        snapshot: &crate::service::AppSnapshot,
        positions: std::collections::HashMap<moiren_core::graph::NodeId, (f32, f32)>,
        source_classes: std::collections::HashMap<
            moiren_core::graph::NodeId,
            super::node_catalog::SourceClass,
        >,
        detached: Option<moiren_core::graph::PortId>,
        world: std::sync::Arc<crate::ui::pages::graph::graph_canvas::CanvasWorld>,
    ) -> Self {
        Self {
            graph: ArcSnapshot::new(snapshot.graph.clone()),
            catalog: ArcSnapshot::new(snapshot.catalog.clone()),
            plugins: PublishRef::new(std::sync::Arc::clone(&snapshot.plugins)),
            app_rows: super::virtual_apps::row_layouts(snapshot),
            positions,
            source_classes,
            importing_nodes: importing_nodes(snapshot),
            detached,
            locale: crate::i18n::current(),
            world,
        }
    }

    pub(crate) fn matches(
        &self,
        snapshot: &crate::service::AppSnapshot,
        positions: &std::collections::HashMap<moiren_core::graph::NodeId, (f32, f32)>,
        source_classes: &std::collections::HashMap<
            moiren_core::graph::NodeId,
            super::node_catalog::SourceClass,
        >,
        detached: Option<moiren_core::graph::PortId>,
    ) -> bool {
        // Pointer fast path on the graph, the catalog and the plugin
        // library; positions, source classes and the import set compare by
        // value because they mutate in place — the classes key the cards'
        // identity icons and the import set the media cards' progress flag.
        self.graph == ArcSnapshot::new(snapshot.graph.clone())
            && self.catalog == ArcSnapshot::new(snapshot.catalog.clone())
            && self.plugins == PublishRef::new(std::sync::Arc::clone(&snapshot.plugins))
            && self.app_rows == super::virtual_apps::row_layouts(snapshot)
            && self.positions == *positions
            && self.source_classes == *source_classes
            && self.importing_nodes == importing_nodes(snapshot)
            && self.detached == detached
            && self.locale == crate::i18n::current()
    }
}

/// The graph page's projection and panel state (design 20 §4): the
/// camera and node position table, the canvas focus handle, the context
/// menu and binding menu (with its scroll), the library search input and
/// pending spawn, the projected frame shared with the meter layer, HUD
/// overlay rects, the canvas size, the hovered card, the spectrum paint
/// scratch, the cached world and selection identities, the shared text
/// shaping cache, and the cached GraphPanel host.
pub(crate) struct GraphViewState {
    pub(crate) camera: Camera,
    pub(crate) text_zoom_settle: Option<gpui_kit::Task<()>>,
    pub(crate) text_pinch_active: bool,
    pub(crate) node_positions: std::collections::HashMap<moiren_core::graph::NodeId, (f32, f32)>,
    /// Presentation-tier source classes (OBS-style split): the class a node
    /// was created under, kept for tone and unbound nodes whose live binding
    /// cannot re-derive it. Bound nodes ignore this and follow their binding
    /// (see [`super::binding_choices::effective_source_class`]).
    pub(crate) source_classes:
        std::collections::HashMap<moiren_core::graph::NodeId, super::node_catalog::SourceClass>,
    pub(crate) focus: FocusHandle,
    pub(crate) context_menu: Option<super::ContextMenu>,
    pub(crate) binding_menu: Option<super::BindingMenu>,
    pub(crate) binding_menu_scroll: ScrollHandle,
    /// The playlist chip's open dropdown, anchored under the chip that
    /// opened it (the binding menu's twin for the media card).
    pub(crate) playlist_menu: Option<super::PlaylistMenu>,
    pub(crate) playlist_menu_scroll: ScrollHandle,
    pub(crate) pending_node_spawn: Option<super::PendingNodeSpawn>,
    pub(crate) node_search: Entity<component::input::InputState>,
    pub(crate) controls: Entity<GraphPanelHost>,
    pub(crate) meter_frame: Entity<GraphMeterLayer>,
    pub(crate) canvas_frame: crate::ui::pages::graph::graph_canvas_view::PreparedFrame,
    pub(crate) overlays: crate::ui::pages::graph::graph_canvas::OverlayRects,
    pub(crate) canvas_size: Option<(f32, f32)>,
    pub(in crate::ui) application_scroll: super::virtual_apps::ApplicationScroll,
    /// Media card list offsets (unscaled), the same shape as the
    /// application rows': shared between the wheel handler and the cached
    /// canvas frame, snapshotted into the cache key.
    pub(in crate::ui) media_scroll: super::media_card::MediaScroll,
    pub(crate) hovered_node: Option<moiren_core::graph::NodeId>,
    pub(in crate::ui) hovered_application: Option<super::virtual_apps::HoveredApplication>,
    /// The media card control under the pointer, maintained by
    /// `interactions::background_move` (a change costs one notify, never a
    /// rebuild) and consumed by the media paint bundle.
    pub(in crate::ui) hovered_media: Option<(moiren_core::graph::NodeId, MediaControl)>,
    /// The media row handle slot's in-flight crossfade between the drag
    /// grip and the playing bars, named by the slot (card and row) it
    /// animates so a grip keeps fading after the pointer left its row;
    /// `None` means at rest (it is dropped once the fade settles, by
    /// `StudioShell::expire_handle_fade`).
    pub(in crate::ui) media_handle_fade: Option<super::media_hover::HandleFade>,
    /// The clear action's armed confirmation (`media_clear`): the card and
    /// active playlist it waits on plus when it armed; `None` is at rest.
    /// Retired by its one-shot patience timer, by the render sync, or by
    /// the confirming press.
    pub(in crate::ui) media_clear_confirm: Option<super::media_clear::ClearConfirm>,
    /// The external file drag's hover target: the media card an OS drag
    /// currently points at, driving the hot layer's drop highlight.
    pub(in crate::ui) media_drop: Option<super::media_drop::MediaDrop>,
    /// The most recent media-card tooltip `media_tooltip::sync` requested —
    /// the dedup record: the same text at the same anchor must not re-run
    /// the overlay's show/switch animation on every pointer report.
    pub(in crate::ui) media_tooltip: Option<super::media_tooltip::MediaTooltip>,
    /// The page's own managed-tooltip layer instance: mounted by [`mount`],
    /// driven by `media_tooltip::sync`/`::press`, hidden by `set_page`.
    pub(crate) media_tooltip_overlay: Entity<gpui_kit::base::TooltipOverlay>,
    pub(crate) spectrum_scratch: Vec<f32>,
    /// The canvas world from the last rebuild, reused whenever nothing it
    /// contains moved (audit A-1).
    pub(crate) world_cache: Option<WorldCache>,
    /// How many times the world actually re-projected; the cache tests
    /// assert gesture frames leave it flat.
    #[cfg(feature = "gpui-test")]
    pub(crate) world_builds: usize,
    /// The selection's canvas-id strings, rebuilt only when the selection
    /// changes — the rebuild path formats one `Debug` id per selected node
    /// otherwise (audit A-1's clone tax).
    pub(crate) selected_ids: Option<(
        std::collections::BTreeSet<moiren_core::graph::NodeId>,
        Rc<Vec<String>>,
    )>,
    /// The selected route's wire id, rebuilt only when the route or the
    /// graph changes (the O(edges) lookup otherwise runs per rebuild).
    pub(crate) selected_wire: Option<SelectedWireCache>,
    /// The paint-time readers the canvas closures capture, built once (they
    /// only capture the shell entity) instead of per rebuild.
    pub(in crate::ui) live_readers: Option<LiveReaderHandles>,
    /// The canvas painters' text shaping cache, shared by the cached paint
    /// and the hot layer (audit A-1).
    pub(in crate::ui) shapes: crate::ui::pages::graph::graph_canvas_view::CanvasShapesHandle,
    /// The media import file dialog is in flight; re-entry while its async
    /// answer is pending would stack dialogs (the same guard as the plugin
    /// import's `import_dialog_open`).
    pub(crate) media_import_dialog: bool,
}

impl GraphViewState {
    pub(crate) fn clear_text_zoom_preview(&mut self) -> bool {
        self.text_zoom_settle = None;
        self.text_pinch_active = false;
        self.shapes.borrow_mut().preview_zoom.take().is_some()
    }
}

/// The selected route's cached wire identity: the route it was resolved
/// for and the graph it was resolved against (audit A-1's clone tax — the
/// O(edges) lookup otherwise runs on every rebuild).
pub(crate) struct SelectedWireCache {
    pub(crate) route: Option<(moiren_core::graph::PortId, moiren_core::graph::PortId)>,
    pub(crate) graph: std::sync::Arc<crate::service::GraphSnapshot>,
    pub(crate) wire: Option<Rc<str>>,
}

/// The paint-time reader closures handed to the canvas view; built once per
/// shell, cloned into every rebuild's paint closures by handle.
#[derive(Clone)]
pub(in crate::ui) struct LiveReaderHandles {
    pub(in crate::ui) levels: Rc<crate::ui::pages::graph::graph_canvas_view::NodeLevelsFn>,
    pub(in crate::ui) spectrum: Rc<crate::ui::pages::graph::graph_canvas_view::NodeSpectrumFn>,
}

pub(crate) fn mount(shell: &StudioShell, this: &Entity<StudioShell>) -> AnyElement {
    let controls = shell
        .graph_view
        .controls
        .clone()
        .cached(StyleRefinement::default().size_full())
        .into_any_element();
    div()
        .relative()
        .flex()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .child(controls)
        .child(shell.graph_view.meter_frame.clone())
        // Keep interactive scrollbars outside the cached canvas and above its
        // live row paint. Prepaint uses the just-published canvas geometry.
        .child(super::virtual_apps::scrollbars(shell, this))
        .child(super::media_scrollbar::scrollbars(shell, this))
        // The media card's managed tooltips: an empty overlay renders an
        // empty div, so it takes no room until a bubble is up; its deferred
        // bubble draws at the window layer, above every card.
        .child(shell.graph_view.media_tooltip_overlay.clone())
        .into_any_element()
}

/// The Graph page's hot surface: live bars over the cached canvas, painting
/// from the frame the canvas prepaint published and the observations of the
/// current frame.
pub(crate) struct GraphMeters {
    shell: WeakEntity<StudioShell>,
    frame: crate::ui::pages::graph::graph_canvas_view::PreparedFrame,
}

impl GraphMeters {
    pub(crate) fn new(
        shell: WeakEntity<StudioShell>,
        frame: crate::ui::pages::graph::graph_canvas_view::PreparedFrame,
    ) -> Self {
        Self { shell, frame }
    }
}

pub(crate) type GraphMeterLayer = HotLayerView<GraphMeters>;

impl HotSurface for GraphMeters {
    type Frame = crate::ui::pages::graph::graph_canvas::CanvasFrame;

    fn pump(&mut self, _window: &mut Window, cx: &mut App) -> bool {
        let Some(shell) = self.shell.upgrade() else {
            return false;
        };
        shell.update(cx, |shell, cx| {
            shell.chrome.frames.graph_frames += 1;
            #[cfg(feature = "gpui-test")]
            shell.trace.borrow_mut().begin(true);
            #[cfg(feature = "gpui-test")]
            let began = std::time::Instant::now();
            shell.pump_meters(cx);
            super::media_drag::pump(shell, cx);
            shell.expire_handle_fade();
            #[cfg(feature = "gpui-test")]
            {
                let mut trace = shell.trace.borrow_mut();
                trace.add(began.elapsed());
                trace.graph_frames += 1;
                trace.finish(shell.metering.node_meter_points.borrow().len());
            }
            shell.frames_wanted(cx)
        })
    }

    fn frame(&self) -> &crate::ui::pages::graph::graph_canvas_view::PreparedFrame {
        &self.frame
    }

    fn paint(
        &self,
        frame: &CanvasFrame,
        _layer: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(shell) = self.shell.upgrade() else {
            return;
        };
        shell.update(cx, |shell, cx| {
            paint_graph_meter_frame(frame, shell, window, cx);
            paint_recorder_readouts(frame, shell, window, cx);
            super::media_live::paint_readouts(frame, shell, window, cx);
            paint_dragged_entities(frame, shell, window, cx);
            paint_connection_ghost(frame, shell, window, cx);
            paint_box_select_band(frame, shell, window, cx);
            paint_fault_tooltip(frame, shell, window, cx);
            paint_app_interaction(frame, shell, window, cx);
            super::media_live::paint_interaction(frame, shell, window, cx);
            super::media_drag::paint(frame, shell, window, cx);
            super::media_drop::paint(frame, shell, window, cx);
        });
    }
}

/// The dragged selection's cards and their wires, painted by the hot layer
/// at the gesture's live offset (audit A-1). During a card drag the cached
/// canvas hides these entities — its frozen paint cannot move them — so this
/// is the only place their pixels reach the screen while the drag holds:
/// wires first (they sit under every card, as in the cached layer), then the
/// cards with their live meters and spectra. Paint order puts them above
/// the static content, which is the one layered difference a gesture hot
/// layer carries: the cached canvas would have interleaved them at their
/// topological depth.
fn paint_dragged_entities(
    frame: &CanvasFrame,
    shell: &mut StudioShell,
    window: &mut Window,
    cx: &mut Context<StudioShell>,
) {
    if shell.graph_gestures.node_drag.is_none() {
        return;
    }
    let dragged: std::collections::BTreeSet<moiren_core::graph::NodeId> =
        shell.selection.nodes.clone();
    let offset = shell.graph_gestures.node_drag_offset;
    let zoom = frame.camera.zoom;
    let origin = (
        f32::from(frame.bounds.origin.x),
        f32::from(frame.bounds.origin.y),
    );
    window.with_content_mask(
        Some(ContentMask {
            bounds: frame.bounds,
        }),
        |window| {
            for wire in &frame.world.wires {
                let src_moved = dragged.contains(&wire.src);
                let dst_moved = dragged.contains(&wire.dst);
                if !src_moved && !dst_moved {
                    continue;
                }
                let move_end = |anchor: (f32, f32)| (anchor.0 + offset.0, anchor.1 + offset.1);
                let from = if src_moved {
                    move_end(wire.from)
                } else {
                    wire.from
                };
                let to = if dst_moved {
                    move_end(wire.to)
                } else {
                    wire.to
                };
                let geometry = crate::ui::pages::graph::graph_canvas::WireCurve::new(from, to)
                    .project(frame.camera);
                crate::ui::pages::graph::graph_canvas_view::paint_wire(
                    frame, wire, &geometry, origin, false, true, window,
                );
            }
            for (index, node) in frame.world.nodes.iter().enumerate() {
                let Some(id) = node.node_id else {
                    continue;
                };
                if !dragged.contains(&id) {
                    continue;
                }
                let layout = frame.nodes[index].translated(offset.0 * zoom, offset.1 * zoom);
                if !layout.card.intersects(&frame.viewport()) {
                    continue;
                }
                let reading = read_card_meters(shell.state.read(cx), id);
                let (elapsed, remaining) = if layout.recording.is_some() {
                    let snapshot = &shell.state.read(cx).snapshot;
                    let session = snapshot.recordings.iter().find(|entry| entry.node == id);
                    (
                        session.and_then(|entry| entry.elapsed_secs()),
                        shell.remaining_recording_secs(snapshot, session, node.channels),
                    )
                } else {
                    (None, None)
                };
                // The curve borrows the subscription table, which the paint
                // below cannot hold across its `cx`: copy it into the
                // shell's scratch buffer, exactly as the meter frame does
                // for the analyzer cards it paints. The shaping cache borrows
                // the graph view too, so it is taken after the scratch, per
                // card.
                let axis = if node.spectrum {
                    let state = shell.state.read(cx);
                    let curve = state.node_spectra.curve(id);
                    shell.graph_view.spectrum_scratch.clear();
                    if let Some(curve) = curve {
                        shell
                            .graph_view
                            .spectrum_scratch
                            .extend_from_slice(curve.points);
                    }
                    curve.map(|curve| (curve.lo_hz, curve.hi_hz))
                } else {
                    None
                };
                let spectrum = axis.map(|(lo_hz, hi_hz)| crate::ui::monitoring::SpectrumCurve {
                    points: &shell.graph_view.spectrum_scratch,
                    lo_hz,
                    hi_hz,
                });
                let mut shapes = shell.graph_view.shapes.borrow_mut();
                crate::ui::pages::graph::graph_canvas_view::paint_node(
                    frame,
                    node,
                    &layout,
                    true,
                    crate::ui::pages::graph::graph_canvas_view::NodeLive {
                        meters: reading.as_ref(),
                        spectrum,
                        media: MediaPaint {
                            scroll: frame.media_scroll(id),
                            // A card drag and a track drag are separate
                            // gestures: the rows ride the card whole here.
                            dragging: None,
                        },
                    },
                    crate::ui::pages::graph::graph_canvas_view::Paint {
                        shapes: &mut shapes,
                        window,
                    },
                    cx,
                );
                if layout.virtual_fader {
                    let snapshot = shell.state.read(cx).snapshot.clone();
                    paint_applications(
                        frame,
                        node,
                        &layout,
                        ApplicationsPaint {
                            snapshot: &snapshot,
                            pointer: None,
                            gesture: shell.graph_gestures.application.as_ref(),
                            views: &shell.metering.application_views,
                        },
                        Paint {
                            shapes: &mut shapes,
                            window,
                        },
                        cx,
                    );
                }
                if let Some(strip) = &layout.recording {
                    crate::ui::pages::graph::graph_canvas_view::paint_recording_clocks(
                        frame,
                        strip,
                        elapsed,
                        remaining,
                        crate::ui::pages::graph::graph_canvas_view::Paint {
                            shapes: &mut shapes,
                            window,
                        },
                        cx,
                    );
                }
                drop(shapes);
                // The media console's live content rides the drag with its
                // card — clock, waveform and progress, playing bars — read
                // every frame like at rest, at the card's live position.
                if node.media.is_some() {
                    super::media_live::paint_card_readouts(
                        frame,
                        super::media_live::CardReadouts {
                            node,
                            layout: &layout,
                            resting: None,
                            overlays: &[],
                        },
                        shell,
                        window,
                        cx,
                    );
                }
            }
        },
    );
    #[cfg(feature = "gpui-test")]
    {
        shell.trace.borrow_mut().graph_gesture_paints += 1;
    }
}

/// The connection drag's ghost line and hover verdict, painted by the hot
/// layer from the drag's live cursor (audit A-1): the cached canvas never
/// sees the cursor, so drag frames cost no rebuild and no cached repaint.
fn paint_connection_ghost(
    frame: &CanvasFrame,
    shell: &mut StudioShell,
    window: &mut Window,
    _cx: &mut Context<StudioShell>,
) {
    let Some(drag) = shell.graph_gestures.connection_drag.as_ref() else {
        return;
    };
    let (port, cursor) = (drag.port, drag.cursor);
    crate::ui::pages::graph::graph_canvas_view::paint_connection_drag(frame, port, cursor, window);
    #[cfg(feature = "gpui-test")]
    {
        shell.trace.borrow_mut().graph_gesture_paints += 1;
    }
}

/// The fault tooltip for the hovered card, when it wears one. Hover lives
/// on the shell outside every panel key, so it reaches the screen through
/// this layer alone: one notified frame paints it, and it stands until
/// the next hover change repaints.
fn paint_fault_tooltip(
    frame: &CanvasFrame,
    shell: &StudioShell,
    window: &mut Window,
    cx: &mut Context<StudioShell>,
) {
    let Some(id) = shell.graph_view.hovered_node else {
        return;
    };
    let Some(index) = frame
        .world
        .nodes
        .iter()
        .position(|node| node.node_id == Some(id))
    else {
        return;
    };
    if !frame.world.nodes[index].faulted {
        return;
    }
    let mut shapes = shell.graph_view.shapes.borrow_mut();
    crate::ui::pages::graph::graph_canvas_view::paint_fault_tooltip(
        frame,
        index,
        crate::ui::pages::graph::graph_canvas_view::Paint {
            shapes: &mut shapes,
            window,
        },
        cx,
    );
}

/// The rubber band, painted from the live drag state by the hot layer once
/// per frame — dynamic pixels cannot live in the cached canvas, whose
/// closures only run on rebuilds. While the band has moved past its
/// threshold this also applies the live selection, exactly as the canvas
/// prepaint used to report it.
fn paint_box_select_band(
    frame: &CanvasFrame,
    shell: &mut StudioShell,
    window: &mut Window,
    _cx: &mut Context<StudioShell>,
) {
    let Some(drag) = shell.graph_gestures.selection_drag.as_ref() else {
        return;
    };
    let (anchor, current) = (drag.anchor, drag.current);
    let a = frame.local_position(anchor);
    let b = frame.local_position(current);
    let left = a.0.min(b.0);
    let top = a.1.min(b.1);
    let screen = frame.window_rect(Bounds {
        origin: point(left, top),
        size: size((a.0 - b.0).abs(), (a.1 - b.1).abs()),
    });
    window.paint_quad(fill(
        screen,
        theme::controls::FOCUS.opacity(theme::ALPHA_SELECTION),
    ));
    window.paint_quad(PaintQuad {
        bounds: screen,
        corner_radii: 2f32.into(),
        background: theme::controls::TRANSPARENT.into(),
        border_widths: 1f32.into(),
        border_color: theme::controls::FOCUS,
        border_style: BorderStyle::default(),
    });
}

/// Snapshot clock readouts stay in the hot layer, including terminal elapsed
/// values and unknowns, without changing the cached graph world.
fn paint_recorder_readouts(
    frame: &CanvasFrame,
    shell: &mut StudioShell,
    window: &mut Window,
    cx: &mut Context<StudioShell>,
) {
    // Dragged cards use their translated layout in paint_dragged_entities.
    let dragging = shell.graph_gestures.node_drag.is_some();
    let overlays = shell.graph_view.overlays.rects();
    window.with_content_mask(
        Some(ContentMask {
            bounds: frame.bounds,
        }),
        |window| {
            for (index, node) in frame.world.nodes.iter().enumerate() {
                let Some(id) = node.node_id else {
                    continue;
                };
                if dragging && shell.selection.nodes.contains(&id) {
                    continue;
                }
                let layout = &frame.nodes[index];
                let Some(strip) = layout.recording.as_ref() else {
                    continue;
                };
                if !layout.card.intersects(&frame.viewport()) {
                    continue;
                }
                // Same rule as the meter tracks: a later card overlapping the
                // strip would be cut into by this overlay's paint.
                let covered = frame.world.nodes[index + 1..]
                    .iter()
                    .zip(&frame.nodes[index + 1..])
                    .any(|(_, later)| {
                        later.card.intersects(&strip.duration.bounds)
                            || later.card.intersects(&strip.remaining.bounds)
                            || later.card.intersects(&strip.dot)
                    });
                if covered {
                    continue;
                }
                let snapshot = &shell.state.read(cx).snapshot;
                let session = snapshot.recordings.iter().find(|entry| entry.node == id);
                let elapsed = session.and_then(|entry| entry.elapsed_secs());
                let remaining = shell.remaining_recording_secs(snapshot, session, node.channels);
                let phase = session.map(|entry| entry.phase);
                let pieces = crate::ui::pages::graph::graph_canvas::carve(
                    frame.window_rect(layout.card),
                    &overlays,
                );
                for piece in pieces {
                    window.with_content_mask(Some(ContentMask { bounds: piece }), |window| {
                        let mut shapes = shell.graph_view.shapes.borrow_mut();
                        crate::ui::pages::graph::graph_canvas_view::paint_recording_clocks(
                            frame,
                            strip,
                            elapsed,
                            remaining,
                            crate::ui::pages::graph::graph_canvas_view::Paint {
                                shapes: &mut shapes,
                                window,
                            },
                            cx,
                        );
                        if phase == Some(RecordingPhase::Recording) {
                            paint_recording_dot_blink(
                                frame,
                                strip,
                                crate::ui::pages::graph::graph_canvas_view::Paint {
                                    shapes: &mut shapes,
                                    window,
                                },
                            );
                        }
                    });
                }
            }
        },
    );
}

/// The recording blink: the strip's status dot dims for the last quarter of
/// every second — a 75% lit duty cycle, the camera/DAW convention for "tape
/// is rolling" with a longer hold. It rides this overlay's 1 Hz snapshot
/// frames — no frame demand of its own — and reads the wall clock so the
/// phase never depends on paint timing. The dimming quad goes over the
/// cached dot rather than erasing it, so the blink works over any card face
/// (fault wash included).
fn paint_recording_dot_blink(
    frame: &CanvasFrame,
    strip: &RecordingLayout,
    paint: crate::ui::pages::graph::graph_canvas_view::Paint<'_>,
) {
    let crate::ui::pages::graph::graph_canvas_view::Paint { shapes: _, window } = paint;
    let lit = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| dot_blink_lit(since.subsec_millis()))
        .unwrap_or(true);
    if lit {
        return;
    }
    let dot = frame.window_rect(strip.dot);
    window.paint_quad(PaintQuad {
        bounds: dot,
        corner_radii: (f32::from(dot.size.width) / 2.).into(),
        // Mostly-opaque card surface over the red dot: the dot reads dimmed,
        // never gone, and no erase of the cached strip is needed.
        background: gpui_kit::Hsla {
            a: 0.72,
            ..crate::ui::theme::SURFACE
        }
        .into(),
        border_widths: 0f32.into(),
        border_color: crate::ui::theme::controls::TRANSPARENT,
        border_style: BorderStyle::default(),
    });
}

/// The blink's square wave: the dot stays lit for 75% of every second and
/// dims over the remaining quarter. Split from the painter so
/// the duty cycle carries its own assertion.
fn dot_blink_lit(subsec_millis: u32) -> bool {
    subsec_millis < 750
}

fn paint_app_interaction(
    frame: &CanvasFrame,
    shell: &StudioShell,
    window: &mut Window,
    cx: &mut Context<StudioShell>,
) {
    let hovered = shell.graph_view.hovered_application;
    let lifted = shell
        .graph_gestures
        .application
        .as_ref()
        .and_then(super::virtual_apps::Gesture::lifted);
    if lifted.is_none() && hovered.is_none() {
        return;
    }
    let snapshot = shell.state.read(cx).snapshot.clone();
    if let Some(style) = application_cursor(
        &snapshot,
        frame,
        lifted.is_some(),
        hovered,
        shell.drag_active(),
    ) {
        window.set_window_cursor_style(style);
    }
    let mut shapes = shell.graph_view.shapes.borrow_mut();
    if let Some(lifted) = lifted {
        paint_app_drag(
            frame,
            &snapshot,
            &lifted,
            &shell.metering.application_views,
            Paint {
                shapes: &mut shapes,
                window,
            },
            cx,
        );
    } else if hovered.is_some() && !shell.drag_active() {
        paint_application_status(
            frame,
            &snapshot,
            window.mouse_position(),
            Paint {
                shapes: &mut shapes,
                window,
            },
            cx,
        );
    }
}

/// The pointer's shape over an application row: the pointing hand over the
/// mute icon, the open hand that offers a movable row's grip, and the closed
/// hand while a row is in flight. `None` leaves the cursor alone — nothing
/// hovered, or another gesture owns the pointer.
fn application_cursor(
    snapshot: &crate::service::AppSnapshot,
    frame: &CanvasFrame,
    lifted: bool,
    hovered: Option<super::virtual_apps::HoveredApplication>,
    dragging: bool,
) -> Option<CursorStyle> {
    if lifted {
        return Some(CursorStyle::ClosedHand);
    }
    if dragging {
        return None;
    }
    let hovered = hovered?;
    match hovered.control {
        super::virtual_apps::RowControl::Icon => return Some(CursorStyle::PointingHand),
        super::virtual_apps::RowControl::Handle => {}
        _ => return None,
    }
    let (device, sessions, row) = frame
        .world
        .nodes
        .iter()
        .zip(&frame.nodes)
        .find(|(node, _)| node.node_id == Some(hovered.node))
        .and_then(|(node, _)| {
            let device = node.vad_playback?;
            let (_, sessions) = super::virtual_apps::sessions(snapshot, device)?;
            let row = sessions.rows.get(hovered.row)?;
            Some((device, sessions, row))
        })?;
    super::virtual_apps::movable(snapshot, device, sessions, row).then_some(CursorStyle::OpenHand)
}

fn paint_graph_meter_frame(
    frame: &CanvasFrame,
    shell: &mut StudioShell,
    window: &mut Window,
    cx: &mut Context<StudioShell>,
) {
    // A box select does NOT rebuild per move — the hot layer owns the bars
    // for the gesture's whole duration, painting them under the band that
    // follows this call. A connection drag now behaves the same: its ghost
    // paints through the hot layer below, and the bars keep coming from
    // here because the cached canvas freezes between rebuilds. A card drag
    // hides the dragged entities from both the cached canvas and this
    // overlay — paint_dragged_entities owns their pixels.
    let dragging = shell.graph_gestures.node_drag.is_some();
    // The HUD overlays (editing toolbar, overview, library handle) live in
    // the cached panel beneath this layer: carve their rects out of every
    // card's mask so live bars never paint over them.
    let overlays = shell.graph_view.overlays.rects();
    window.with_content_mask(
        Some(ContentMask {
            bounds: frame.bounds,
        }),
        |window| {
            for (index, node) in frame.world.nodes.iter().enumerate() {
                let Some(id) = node.node_id else {
                    continue;
                };
                if dragging && shell.selection.nodes.contains(&id) {
                    continue;
                }
                let layout = &frame.nodes[index];
                if !layout.card.intersects(&frame.viewport()) {
                    continue;
                }
                if layout.virtual_fader {
                    let snapshot = shell.state.read(cx).snapshot.clone();
                    let mut occlusions = overlays.clone();
                    occlusions.extend(
                        frame.nodes[index + 1..]
                            .iter()
                            .filter(|later| later.card.intersects(&layout.card))
                            .map(|later| frame.window_rect(later.card)),
                    );
                    let pointer = (!shell.drag_active()
                        && shell
                            .graph_view
                            .hovered_application
                            .is_some_and(|hovered| hovered.node == id))
                    .then(|| window.mouse_position());
                    let pieces =
                        super::graph_canvas::carve(frame.window_rect(layout.card), &occlusions);
                    let reading = read_card_meters(shell.state.read(cx), id);
                    for piece in pieces {
                        window.with_content_mask(Some(ContentMask { bounds: piece }), |window| {
                            paint_virtual_fader(frame, node, layout, reading.as_ref(), window);
                            let mut shapes = shell.graph_view.shapes.borrow_mut();
                            paint_applications(
                                frame,
                                node,
                                layout,
                                ApplicationsPaint {
                                    snapshot: &snapshot,
                                    pointer,
                                    gesture: shell.graph_gestures.application.as_ref(),
                                    views: &shell.metering.application_views,
                                },
                                Paint {
                                    shapes: &mut shapes,
                                    window,
                                },
                                cx,
                            );
                        });
                    }
                    continue;
                }
                let reading = read_card_meters(shell.state.read(cx), id);
                // A dynamics card's attenuation dot rides the hot layer: the
                // cached canvas strips the reduction before it paints, so only
                // this frame's real reading may place the dot.
                let attenuation = crate::ui::pages::graph::graph_canvas_view::dynamics_attenuation(
                    node.curve.as_ref(),
                    reading.as_ref().and_then(|reading| reading.reduction_db),
                );
                let ducker_point =
                    if matches!(node.curve, Some(super::graph_canvas::CurveSpec::Ducker(_))) {
                        super::headline::ducker_point_db(
                            shell.state.read(cx).detector_levels.amplitude(id),
                            reading.as_ref().and_then(|r| r.reduction_db),
                        )
                    } else {
                        None
                    };
                // The canvas paints cards in frame order, later ones on
                // top. A later card overlapping this node's meter tracks
                // (or its spectrum plot) would be cut into by the overlay's
                // opaque paint, so leave those to the cached canvas until
                // the next rebuild.
                let fader = node
                    .knobs
                    .first()
                    .zip(layout.knobs.first())
                    .filter(|(knob, _)| knob.control.horizontal());
                let covered = frame.world.nodes[index + 1..]
                    .iter()
                    .zip(&frame.nodes[index + 1..])
                    .any(|(_, later)| {
                        later.card.intersects(&layout.meter)
                            || fader.is_some_and(|(_, fader)| later.card.intersects(&fader.dial))
                            || layout
                                .reduction
                                .is_some_and(|rail| later.card.intersects(&rail))
                            || layout
                                .spectrum
                                .is_some_and(|plot| later.card.intersects(&plot))
                            || ((attenuation.is_some() || ducker_point.is_some())
                                && layout
                                    .curve
                                    .is_some_and(|curve| later.card.intersects(&curve)))
                    });
                if covered {
                    continue;
                }
                // The curve borrows the subscription table, which the paint
                // below cannot hold across its `cx`: copy it into the
                // shell's scratch buffer (sized once, never reallocated at
                // steady state).
                let axis = if layout.spectrum.is_some() {
                    let state = shell.state.read(cx);
                    let curve = state.node_spectra.curve(id);
                    shell.graph_view.spectrum_scratch.clear();
                    if let Some(curve) = curve {
                        shell
                            .graph_view
                            .spectrum_scratch
                            .extend_from_slice(curve.points);
                    }
                    curve.map(|curve| (curve.lo_hz, curve.hi_hz))
                } else {
                    None
                };
                let pieces = crate::ui::pages::graph::graph_canvas::carve(
                    frame.window_rect(layout.card),
                    &overlays,
                );
                for piece in pieces {
                    window.with_content_mask(Some(ContentMask { bounds: piece }), |window| {
                        if layout.spectrum.is_some() {
                            let curve =
                                axis.map(|(lo_hz, hi_hz)| crate::ui::monitoring::SpectrumCurve {
                                    points: &shell.graph_view.spectrum_scratch,
                                    lo_hz,
                                    hi_hz,
                                });
                            let mut shapes = shell.graph_view.shapes.borrow_mut();
                            crate::ui::pages::graph::graph_canvas_view::paint_spectrum_body(
                                frame,
                                layout,
                                &node.detail,
                                node.tint(),
                                curve,
                                crate::ui::pages::graph::graph_canvas_view::Paint {
                                    shapes: &mut shapes,
                                    window,
                                },
                                cx,
                            );
                        }
                        if let (Some(point), Some(bounds)) = (ducker_point, layout.curve) {
                            super::headline::paint_ducker_point(
                                frame.window_rect(bounds),
                                point,
                                layout.scale,
                                window,
                            );
                        }
                        if let Some((curve, reduction_db)) = attenuation {
                            crate::ui::pages::graph::graph_canvas_view::paint_dynamics_attenuation(
                                frame,
                                layout,
                                curve,
                                reduction_db,
                                node.tint(),
                                window,
                            );
                        }
                        if let Some((knob, fader)) = fader {
                            crate::ui::pages::graph::graph_canvas_view::paint_fader_track(
                                frame.window_rect(fader.dial),
                                knob,
                                layout.scale,
                                reading.as_ref().and_then(|reading| reading.levels.as_ref()),
                                window,
                            );
                        }
                        crate::ui::pages::graph::graph_canvas_view::paint_meter_bars(
                            frame,
                            layout,
                            reading.as_ref(),
                            window,
                        );
                    });
                }
            }
        },
    );
    #[cfg(feature = "gpui-test")]
    {
        shell.trace.borrow_mut().graph_meter_paints += 1;
    }
}

/// The shell's live spectrum curve for the canvas paint closure, copied
/// out at rebuild time so the cached paint owns
/// what it draws. `None` paints the plot's furniture alone — or when the
/// shell is gone: the handle is weak, because the closures live on the
/// shell itself and a strong capture would retain the closed window.
pub(in crate::ui) fn node_spectrum(
    this: &WeakEntity<StudioShell>,
) -> Rc<crate::ui::pages::graph::graph_canvas_view::NodeSpectrumFn> {
    let this = this.clone();
    Rc::new(move |id, cx: &App| {
        let this = this.upgrade()?;
        let state = this.read(cx).state.read(cx);
        state.node_spectra.curve(id).map(|curve| {
            crate::ui::pages::graph::graph_canvas_view::NodeSpectrumReading {
                points: curve.points.into(),
                lo_hz: curve.lo_hz,
                hi_hz: curve.hi_hz,
            }
        })
    })
}

/// The shell's live meter readings for the canvas paint closure: display
/// ballistics plus latched clips for one node, read at paint time so meter
/// motion repaints without re-projecting the graph. `None` keeps tracks
/// empty — or when the shell is gone: the handle is weak, because the
/// closures live on the shell itself and a strong capture would retain the
/// closed window.
pub(in crate::ui) fn node_levels(
    this: &WeakEntity<StudioShell>,
) -> Rc<crate::ui::pages::graph::graph_canvas_view::NodeLevelsFn> {
    let this = this.clone();
    Rc::new(move |id, cx: &App| {
        let this = this.upgrade()?;
        let state = this.read(cx).state.read(cx);
        read_card_meters(state, id)
    })
}

fn read_card_meters(
    state: &crate::ui::state::UiState,
    id: moiren_core::graph::NodeId,
) -> Option<crate::ui::pages::graph::graph_canvas_view::NodeMeterReading> {
    let levels = state.node_meters.levels(id);
    let mono = state
        .node_meters
        .channel_levels(id)
        .and_then(|levels| match levels {
            [level] => Some(*level),
            _ => None,
        });
    let reduction_db = state.node_reductions.reading_db(id);
    let clips = state.node_meters.clips(id);
    (levels.is_some() || mono.is_some() || reduction_db.is_some() || clips.contains(&true))
        .then_some({
            crate::ui::pages::graph::graph_canvas_view::NodeMeterReading {
                levels,
                mono,
                clips,
                reduction_db,
            }
        })
}

#[cfg(test)]
mod blink_tests {
    use super::dot_blink_lit;

    /// The square wave the dot blink rides: lit for three quarters of every
    /// second, dim over the remaining quarter.
    #[test]
    fn dot_blink_holds_a_75_percent_lit_duty_cycle() {
        assert!(dot_blink_lit(0));
        assert!(dot_blink_lit(749));
        assert!(!dot_blink_lit(750), "the dot dims over the last quarter");
        assert!(!dot_blink_lit(999));
    }
}
