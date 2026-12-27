use moiren_i18n::t;

use std::rc::Rc;

use super::*;

mod arrange;
pub(crate) mod binding_choices;
pub(in crate::ui) mod binding_menu;
pub(in crate::ui) mod card_fader;
mod chip_menu;
mod context_menu;
mod geometry;
pub mod graph_canvas;
pub mod graph_canvas_view;
mod interactions;
mod library;
pub(in crate::ui) mod media;
pub mod node_catalog;
mod playlist_menu;
mod scroll;
pub(in crate::ui) mod virtual_apps;
pub(crate) use binding_menu::{
    BindingMenu, overlay as binding_menu_overlay, sync as sync_binding_menu,
};
pub(in crate::ui) use media::card::sync_media_scroll;
// Only the screenshot scenes arm the confirmation directly; they exist
// under the test feature alone.
#[cfg(feature = "gpui-test")]
pub(in crate::ui) use media::clear::arm as arm_media_clear;
pub(in crate::ui) use media::clear::sync as sync_media_clear;
pub(crate) use playlist_menu::{
    PlaylistMenu, overlay as playlist_menu_overlay, sync as sync_playlist_menu,
};
pub(in crate::ui) mod vad_sessions;
pub(crate) use context_menu::overlay as context_menu_overlay;
pub(crate) mod page;
pub(crate) use library::PendingNodeSpawn;
pub(crate) use library::{library, library_rail};

#[derive(Clone, Copy)]
pub(crate) struct KnobDrag {
    node: moiren_core::graph::NodeId,
    control: graph_canvas::KnobControl,
    start_axis: f32,
    start_value: f64,
    fader: Option<(graph_canvas::FaderAxis, f32)>,
}

/// The graph canvas's in-flight pointer gestures (design 20 §4): node
/// drags (with their live offset and alignment guides), the rubber-band
/// selection, connection drags, knob drags, background pan/click state,
/// the right-press anchor, and the hand-tool toggle.
#[derive(Default)]
pub(crate) struct GraphInteractionState {
    /// The card drag in flight: the pressed node and the window-space press
    /// anchor, fixed for the gesture's whole duration.
    pub(crate) node_drag: Option<(moiren_core::graph::NodeId, f32, f32)>,
    /// The dragged selection's live world-space offset. Positions only
    /// commit here at release — during the drag the offset reaches the
    /// screen through the hot layer alone, so no pointer report has to
    /// rebuild the page (audit A-1).
    pub(crate) node_drag_offset: (f32, f32),
    pub(crate) selection_drag: Option<SelectionDrag>,
    pub(crate) connection_drag: Option<ConnectionDrag>,
    pub(crate) knob_drag: Option<KnobDrag>,
    scroll_target: Option<scroll::Target>,
    pub(in crate::ui) faders:
        std::collections::BTreeMap<moiren_core::graph::NodeId, crate::ui::editors::SliderSlot>,
    pub(in crate::ui) application: Option<virtual_apps::Gesture>,
    /// The media card's in-flight track-row reorder drag; its `moved` flag
    /// drives the same frame demand and canvas yield as the gestures above.
    pub(in crate::ui) media: Option<media::card::Gesture>,
    /// The media card's in-flight waveform scrub: armed by a press on the
    /// strip, it paces seeks while the pointer drags and settles one final
    /// seek at release. Armed counts as a drag for the frame demand and the
    /// canvas yield, like every other card gesture.
    pub(in crate::ui) media_seek: Option<media::seek::Gesture>,
    pub(crate) pan_grab: Option<(f32, f32)>,
    background_click: Option<(f32, f32)>,
    right_press: Option<(f32, f32)>,
    pub(crate) drag_guides: Option<crate::ui::pages::graph::graph_canvas::DragGuides>,
    hand_tool: bool,
}

/// The workspace selection (design 20 §4): the multi-selection set, its
/// primary (last-clicked) member that drives the inspector, the optional
/// selected port (always owned by `node`; `PortId` is unique across inputs
/// and outputs in `LogicalGraph`), and the route pick the matrix/inspectors
/// target.
#[derive(Default)]
pub(crate) struct Selection {
    pub(crate) node: Option<moiren_core::graph::NodeId>,
    pub(crate) nodes: std::collections::BTreeSet<moiren_core::graph::NodeId>,
    pub(crate) route: Option<(moiren_core::graph::PortId, moiren_core::graph::PortId)>,
    pub(crate) port: Option<moiren_core::graph::PortId>,
}

impl Selection {
    pub(crate) fn clear(&mut self) {
        self.nodes.clear();
        self.node = None;
        self.route = None;
        self.port = None;
    }

    pub(crate) fn select_node(&mut self, node: moiren_core::graph::NodeId) {
        self.nodes.clear();
        self.nodes.insert(node);
        self.node = Some(node);
        self.route = None;
        self.port = None;
    }

    pub(crate) fn select_port(
        &mut self,
        owner: moiren_core::graph::NodeId,
        port: moiren_core::graph::PortId,
    ) {
        self.nodes.clear();
        self.nodes.insert(owner);
        self.node = Some(owner);
        self.route = None;
        self.port = Some(port);
    }

    pub(crate) fn select_route(
        &mut self,
        route: Option<(moiren_core::graph::PortId, moiren_core::graph::PortId)>,
    ) {
        self.nodes.clear();
        self.node = None;
        self.port = None;
        self.route = route;
    }

    pub(crate) fn has_any(&self) -> bool {
        self.node.is_some() || !self.nodes.is_empty() || self.route.is_some() || self.port.is_some()
    }

    /// Drops deleted nodes and clears a port selection whose owner is no
    /// longer primary or whose port was removed from the graph.
    pub(crate) fn reconcile(&mut self, graph: &moiren_core::graph::LogicalGraph) {
        self.nodes.retain(|id| graph.get_node(*id).is_ok());
        if let Some(id) = self.node
            && graph.get_node(id).is_err()
        {
            self.node = None;
        }
        if let Some(port) = self.port {
            let valid = self.node.is_some_and(|owner| {
                graph.get_node(owner).is_ok_and(|node| {
                    node.inputs()
                        .iter()
                        .chain(node.outputs())
                        .any(|p| p.id() == port)
                })
            });
            if !valid {
                self.port = None;
            }
        }
    }
}

#[cfg(all(test, feature = "gpui-test"))]
mod tests;

/// An existing edge picked up off its input by a connection drag: the edge
/// stays in the service until release commits, while the canvas shows the
/// head as free and the drag pulls from the edge's source output.
#[derive(Clone, Copy, PartialEq, Eq)]
struct DetachedEdge {
    edge: moiren_core::graph::EdgeId,
    destination: moiren_core::graph::PortId,
}

/// One port's wire end in flight during a connection drag. `pressed` is the
/// port the press landed on before a detached-edge rewrite (a grabbed
/// occupied input keeps its own identity so a click can select it), `origin`
/// is the world-space press point, and `moved` latches once the pointer
/// leaves the click slop so dragging out and back never misfires as a click.
#[derive(Clone, Copy)]
pub(crate) struct ConnectionDrag {
    pressed: crate::ui::pages::graph::graph_canvas::PortTarget,
    origin: (f32, f32),
    moved: bool,
    port: crate::ui::pages::graph::graph_canvas::PortTarget,
    cursor: (f32, f32),
    detached: Option<DetachedEdge>,
}

/// A rubber-band selection drag on the canvas background. Starts as a plain
/// background click; past the 3 px threshold it becomes a live band that
/// replaces the selection (or unions with `base` when Ctrl/Shift held).
pub(crate) struct SelectionDrag {
    anchor: (f32, f32),
    current: (f32, f32),
    additive: bool,
    base: std::collections::BTreeSet<moiren_core::graph::NodeId>,
    moved: bool,
    hits: std::collections::BTreeSet<moiren_core::graph::NodeId>,
}

/// The canvas context menu: over a node (identity actions plus the tint
/// palette) or over the background (arrange). `at` is the window-space
/// release point the menu anchors to.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum ContextMenu {
    Node {
        node: moiren_core::graph::NodeId,
        at: (f32, f32),
    },
    Background {
        at: (f32, f32),
    },
}

impl StudioShell {
    /// The rubber band's live application, driven by the meter hot layer
    /// once per frame while a box select is in flight. Returns whether the
    /// selection changed (the caller notifies once per change, not per
    /// frame).
    fn apply_box_select(
        &mut self,
        rect: Bounds<f32>,
        nodes: &[crate::ui::pages::graph::graph_canvas::CanvasNode],
        additive: bool,
        _cx: &mut Context<Self>,
    ) -> bool {
        let hits: std::collections::BTreeSet<moiren_core::graph::NodeId> = nodes
            .iter()
            .filter(|node| {
                crate::ui::pages::graph::graph_canvas::NodeLayout::new(node)
                    .card
                    .intersects(&rect)
            })
            .filter_map(|node| node.node_id)
            .collect();
        let Some(drag) = self.graph_gestures.selection_drag.as_mut() else {
            return false;
        };
        if !drag.moved {
            return false;
        }
        drag.hits = hits;
        let selection = if additive {
            drag.base.union(&drag.hits).copied().collect()
        } else {
            drag.hits.clone()
        };
        if self.selection.nodes == selection {
            return false;
        }
        self.selection.nodes = selection;
        if self.selection.nodes.len() == 1 {
            self.selection.node = self.selection.nodes.iter().next().copied();
        } else if self
            .selection
            .node
            .is_none_or(|id| !self.selection.nodes.contains(&id))
        {
            self.selection.node = None;
        }
        if !self.selection.nodes.is_empty() {
            self.selection.route = None;
            self.selection.port = None;
        }
        true
    }

    /// Commits the in-flight card drag: its live offset lands in the stored
    /// positions exactly once, at the gesture's end (audit A-1 — during the
    /// drag the offset painted through the hot layer and the key stayed
    /// put). Every path that ends a drag goes through here, with or without
    /// a pointer event: release, Escape, page switch, a pan grab taking
    /// over. Returns whether a drag was actually ended, so the caller knows
    /// to rebuild (the cached canvas un-hides the dragged entities).
    pub(crate) fn commit_node_drag(&mut self) -> bool {
        let active = self.graph_gestures.node_drag.take().is_some();
        self.graph_gestures.drag_guides = None;
        let offset = std::mem::take(&mut self.graph_gestures.node_drag_offset);
        if active && offset != (0., 0.) {
            for id in self.selection.nodes.iter().copied().collect::<Vec<_>>() {
                if let Some(position) = self.graph_view.node_positions.get_mut(&id) {
                    position.0 += offset.0;
                    position.1 += offset.1;
                }
            }
        }
        active
    }

    /// Shared pointer-session preamble for canvas hit targets: cancel any
    /// in-flight drag or click first; under the hand tool the pointer instead
    /// becomes a pan grab. Returns true when the hand tool consumed the event.
    fn begin_pointer_session(&mut self, window: &mut Window) -> bool {
        self.commit_node_drag();
        self.graph_gestures.pan_grab = None;
        self.graph_gestures.background_click = None;
        self.graph_gestures.selection_drag = None;
        self.graph_gestures.connection_drag = None;
        card_fader::cancel(self);
        self.graph_gestures.knob_drag = None;
        self.graph_gestures.application = None;
        self.graph_gestures.media = None;
        self.graph_gestures.media_seek = None;
        // A fresh pointer session folds the playlist menu too. The
        // occluding layer normally eats presses outside it first; this is
        // the belt for paths that bypass the layer.
        self.graph_view.playlist_menu = None;
        self.sync_drag_demand();
        if self.graph_gestures.hand_tool {
            let position = window.mouse_position();
            self.graph_gestures.pan_grab = Some((f32::from(position.x), f32::from(position.y)));
            self.sync_drag_demand();
            true
        } else {
            false
        }
    }

    /// Cancels every in-flight gesture without a pointer event to consume
    /// it: the canvas gestures below plus the mixer-style slider drags
    /// ([`Self::cancel_active_drags`]). Lifecycle paths that unmount a
    /// surface or steal the pointer (page switch, project load, window
    /// deactivation) drop the closing mouse-up on the floor; a canvas grab
    /// left armed there would paint a stale rubber band and pin the DRAG
    /// frame demand after the user has moved on, and a slider slot left
    /// dragging would keep its snapshot write-back suppressed forever — the
    /// kit delivers the slider's `Release` only through the slider
    /// element's own mouse-up listeners, so a view that unmounted mid-drag
    /// never synthesizes one (issue #81). Same effect as the canvas's
    /// Escape handler.
    pub(crate) fn cancel_active_gesture(&mut self, cx: &mut Context<Self>) {
        self.graph_gestures.scroll_target = None;
        let gestures_cancelled = self.cancel_canvas_gestures(cx);
        // The camera-only gestures ride along on the Escape and lifecycle
        // paths: a hand-tool pan or a pending background click makes no
        // sense once the surface that owned the pointer is gone.
        let camera_active = self.graph_gestures.pan_grab.is_some()
            || self.graph_gestures.background_click.is_some();
        self.graph_gestures.pan_grab = None;
        self.graph_gestures.background_click = None;
        let cancelled = gestures_cancelled || camera_active;
        // Keyboard focus stays on the canvas while the page's popovers are
        // open, so Escape lands here: it dismisses them too. The session
        // popover and the context menu ride along — they can be open on
        // any page, and on the graph page this is the Escape path that
        // reaches them.
        let dismissed = self.graph_view.binding_menu.take().is_some()
            | std::mem::take(&mut self.graph_view.playlist_menu).is_some()
            | std::mem::take(&mut self.graph_view.context_menu).is_some()
            | std::mem::take(&mut self.graph_gestures.right_press).is_some()
            | std::mem::take(&mut self.chrome.project_menu);
        if cancelled {
            self.sync_drag_demand();
        }
        let settled_text = self.graph_view.clear_text_zoom_preview();
        if cancelled || dismissed || settled_text {
            cx.notify();
        }
    }

    /// Cancels every in-flight canvas gesture that edits graph state or the
    /// selection — the card drag (which commits where it put the cards,
    /// like every other end of a drag), the rubber band, the connection
    /// drag, knob drags, and the application-row and media-card gestures —
    /// together with the mixer-style slider drags
    /// ([`Self::cancel_active_drags`]). Camera-only gestures (the hand-tool
    /// pan, a pending background click) and open popovers are left alone;
    /// [`Self::cancel_active_gesture`] adds those for the Escape and
    /// lifecycle paths, and the journal shortcuts use this half so a step
    /// under a live drag (Ctrl+Z while a wire is being pulled) never leaves
    /// a drag aiming at topology the undo just replaced (audit SD-7, 11-03
    /// leftover). Returns whether any gesture was in flight, so the caller
    /// can fold that into its notify decision.
    pub(crate) fn cancel_canvas_gestures(&mut self, cx: &mut Context<Self>) -> bool {
        // A drag ended without its pointer event still commits: the offset
        // rode the hot layer, so the cards keep where the drag put them,
        // exactly as the per-frame writes used to (audit A-1).
        let committed = self.commit_node_drag();
        let sliders_cancelled = self.cancel_active_drags(cx);
        let cancelled = committed
            || sliders_cancelled
            || self.graph_gestures.selection_drag.is_some()
            || self.graph_gestures.connection_drag.is_some()
            || self.graph_gestures.knob_drag.is_some()
            || self.graph_gestures.application.is_some()
            || self.graph_gestures.media.is_some()
            || self.graph_gestures.media_seek.is_some();
        self.graph_gestures.connection_drag = None;
        self.graph_gestures.selection_drag = None;
        self.graph_gestures.knob_drag = None;
        self.graph_gestures.application = None;
        self.graph_gestures.media = None;
        self.graph_gestures.media_seek = None;
        if cancelled {
            self.sync_drag_demand();
        }
        cancelled
    }

    pub(crate) fn clear_canvas_selection(&mut self) {
        self.selection.clear();
    }

    /// Selects a port on the canvas: the owner becomes the primary selection
    /// (the inspector keeps showing the node and calls the port out), any
    /// route selection drops. A port the current frame no longer knows only
    /// drops a stale selection.
    pub(crate) fn select_port(
        &mut self,
        port: moiren_core::graph::PortId,
        owner: Option<moiren_core::graph::NodeId>,
    ) {
        let Some(owner) = owner else {
            self.selection.port = None;
            return;
        };
        self.selection.select_port(owner, port);
    }

    /// The "arrange" action: re-lays the whole graph into DAG layers, writes
    /// the presentation position table (like a card drag, not an undo step),
    /// and fits the camera to the result. Fit mode re-fits on its own; an
    /// adjusted camera is fitted once here so the arranged graph lands in
    /// view.
    fn arrange_graph(&mut self, cx: &mut Context<Self>) {
        let world = {
            let state = self.state.read(cx);
            crate::ui::pages::graph::graph_canvas::CanvasWorld::positioned(
                &state.snapshot,
                &self.graph_view.node_positions,
                &self.graph_view.source_classes,
            )
        };
        let sizes: arrange::CardSizes = world
            .nodes
            .iter()
            .filter_map(|node| {
                let id = node.node_id?;
                let card = crate::ui::pages::graph::graph_canvas::NodeLayout::new(node).card;
                Some((id, (card.size.width, card.size.height)))
            })
            .collect();
        let snapshot = &self.state.read(cx).snapshot;
        let arranged = arrange::arrange(&snapshot.graph.graph, &sizes);
        let bbox = arrange::bounds(&arranged, &sizes);
        for node in arranged {
            self.graph_view
                .node_positions
                .insert(node.node_id, node.position);
        }
        if let Some((width, height)) = self.graph_view.canvas_size {
            self.graph_view
                .camera
                .fit(size(px(width), px(height)), bbox);
        }
        cx.notify();
    }

    /// Single selection over a node, clearing routes and the rest of the
    /// band — the context menu's identity actions act on this node alone.
    fn select_single_node(&mut self, node: moiren_core::graph::NodeId) {
        self.selection.select_node(node);
    }

    /// The context menu's delete: a right click on a card inside the current
    /// band takes the whole band — one edit, one undo step, like Delete on
    /// the selection — and clears the selection with it; a card outside the
    /// band deletes alone and leaves the band as it was.
    pub(crate) fn delete_node_or_band(
        &mut self,
        node: moiren_core::graph::NodeId,
        cx: &mut Context<Self>,
    ) {
        let in_band = self.selection.nodes.contains(&node);
        let targets: Vec<_> = if in_band {
            self.selection.nodes.iter().copied().collect()
        } else {
            vec![node]
        };
        self.state.update(cx, |state, _| {
            state.dispatch(AppRequest::EditGraph(
                crate::service::GraphEdit::RemoveNodes(targets),
            ))
        });
        if in_band {
            self.selection.clear();
        }
    }

    /// Jump navigation for "locate in graph" affordances (design 23 §3.6):
    /// switch to the Graph page, single-select the node, and open the
    /// inspector. The zoom is preserved; a node outside the viewport pans to
    /// the viewport's center, and an unknown canvas size skips the pan — the
    /// graph's first-frame fit covers it. A node that no longer exists in
    /// the candidate does nothing. Navigation only: it writes no graph
    /// state.
    pub(crate) fn reveal_node(&mut self, node: moiren_core::graph::NodeId, cx: &mut Context<Self>) {
        let anchor = {
            let state = self.state.read(cx);
            if state.snapshot.graph.node(node).is_none() {
                return;
            }
            crate::ui::pages::graph::graph_canvas::CanvasWorld::positioned(
                &state.snapshot,
                &self.graph_view.node_positions,
                &self.graph_view.source_classes,
            )
            .nodes
            .into_iter()
            .find(|card| card.node_id == Some(node))
            .map(|card| (card.x, card.y))
        };
        self.set_page(Page::Graph, cx);
        self.select_single_node(node);
        self.open_inspector();
        if let (Some((x, y)), Some((viewport_w, viewport_h))) =
            (anchor, self.graph_view.canvas_size)
        {
            let (canvas_x, canvas_y) = self.graph_view.camera.world_to_canvas((x, y));
            if canvas_x < 0. || canvas_y < 0. || canvas_x > viewport_w || canvas_y > viewport_h {
                self.graph_view
                    .camera
                    .pan_by(viewport_w / 2. - canvas_x, viewport_h / 2. - canvas_y);
            }
        }
        cx.notify();
    }

    /// Enters the inspector's inline rename for `node`, seeded with the
    /// label it shows today and focused so typing replaces it immediately.
    pub(in crate::ui) fn begin_node_rename(
        &mut self,
        node: moiren_core::graph::NodeId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let initial = {
            let state = self.state.read(cx);
            state
                .snapshot
                .graph
                .node(node)
                .map(crate::ui::presentation::display_label)
        };
        let input = self.inspector.update(cx, |inspector, _| {
            inspector.node_name_editing = Some(node);
            inspector.node_name.clone()
        });
        if let Some(initial) = initial {
            input.update(cx, |input, cx| input.set_value(initial, window, cx));
        }
        let handle = input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    }

    fn delete_graph_selection(&mut self, cx: &mut Context<Self>) {
        // The primary selection may have been set from outside the canvas
        // (mixer strip, library locator); it always deletes with the band.
        if let Some(id) = self.selection.node {
            self.selection.nodes.insert(id);
        }
        // The whole band goes in one edit — one candidate revision, one
        // undo step — instead of one `RemoveNode` per card, which left the
        // journal with as many steps as there were selected cards and let
        // a rejected member split the deletion.
        let band: Vec<_> = self.selection.nodes.iter().copied().collect();
        let removed = !band.is_empty()
            && self.state.update(cx, |state, _| {
                state
                    .try_dispatch(AppRequest::EditGraph(
                        crate::service::GraphEdit::RemoveNodes(band),
                    ))
                    .is_ok()
            });
        if !removed {
            let edge_id = {
                let graph = &self.state.read(cx).snapshot.graph.graph;
                self.selection.route.and_then(|ports| {
                    graph
                        .edges()
                        .iter()
                        .find(|edge| (edge.src_port(), edge.dst_port()) == ports)
                        .map(|edge| edge.id())
                })
            };
            if let Some(edge_id) = edge_id
                && self.state.update(cx, |state, _| {
                    state
                        .try_dispatch(AppRequest::EditGraph(
                            crate::service::GraphEdit::Disconnect(edge_id),
                        ))
                        .is_ok()
                })
            {
                self.selection.route = None;
            }
        } else {
            self.selection.clear();
        }
        self.graph_gestures.connection_drag = None;
        self.commit_node_drag();
        cx.notify();
    }
}

/// The graph page's cached content: canvas, library, editing toolbar. The
/// shell renders this through [`page::page`], which caches it behind
/// [`page::ControlsKey`] and adds the animation-owner meter frame as a
/// sibling.
pub(crate) fn page(
    shell: &mut StudioShell,
    window: &Window,
    cx: &mut Context<StudioShell>,
) -> AnyElement {
    // The canvas world (audit A-1): re-projecting it costs a dozen heap
    // strings per node plus a topology walk, and every rebuild used to pay
    // that even when only the camera or a drag cursor moved. The cache
    // reuses the last projection whenever nothing it contains moved; the
    // cheap camera layout projection runs per rebuild regardless.
    let state = shell.state.read(cx);
    let detached = shell
        .graph_gestures
        .connection_drag
        .as_ref()
        .and_then(|drag| drag.detached)
        .map(|picked| picked.destination);
    let world = {
        let reused = shell
            .graph_view
            .world_cache
            .as_ref()
            .filter(|cache| {
                cache.matches(
                    &state.snapshot,
                    &shell.graph_view.node_positions,
                    &shell.graph_view.source_classes,
                    detached,
                )
            })
            .map(|cache| cache.world.clone());
        match reused {
            Some(world) => world,
            None => {
                // A wire end picked up off an input is already in flight:
                // drop it from the projection so the canvas paints the drag
                // as a free head (no stale line, an empty origin port, and
                // no phantom Displacing/Cycles verdicts against the edge
                // being moved). The drop rides the cache key, so release
                // puts the wire back with one rebuild.
                let mut world = crate::ui::pages::graph::graph_canvas::CanvasWorld::positioned(
                    &state.snapshot,
                    &shell.graph_view.node_positions,
                    &shell.graph_view.source_classes,
                );
                if let Some(destination) = detached {
                    world.wires.retain(|wire| wire.dst_port != destination);
                }
                let world = std::sync::Arc::new(world);
                shell.graph_view.world_cache = Some(page::WorldCache::build(
                    &state.snapshot,
                    shell.graph_view.node_positions.clone(),
                    shell.graph_view.source_classes.clone(),
                    detached,
                    world.clone(),
                ));
                #[cfg(feature = "gpui-test")]
                {
                    shell.graph_view.world_builds += 1;
                }
                world
            }
        }
    };
    // Meter bar readings are not baked in: the canvas paint consults the
    // live ballistics per draw, so meter motion repaints without the page
    // cache being invalidated or the world being re-projected.
    let camera = shell.graph_view.camera;
    // The canvas view identifies nodes by their Debug id string; this is the
    // single NodeId -> canvas-id conversion on the render path. Cached until
    // the selection changes: a pan or zoom frame must not re-format every
    // selected id (audit A-1's clone tax).
    let selected_ids = match &shell.graph_view.selected_ids {
        Some((nodes, ids)) if *nodes == shell.selection.nodes => ids.clone(),
        _ => {
            let ids = Rc::new(
                shell
                    .selection
                    .nodes
                    .iter()
                    .map(|id| format!("{id:?}"))
                    .collect::<Vec<String>>(),
            );
            shell.graph_view.selected_ids = Some((shell.selection.nodes.clone(), Rc::clone(&ids)));
            ids
        }
    };
    let selected_wire = shell.selection.route.and_then(|ports| {
        let cached = shell.graph_view.selected_wire.as_ref().and_then(|cache| {
            ((cache.route == Some(ports)
                && std::sync::Arc::ptr_eq(&cache.graph, &state.snapshot.graph))
            .then(|| cache.wire.clone()))
            .flatten()
        });
        cached.or_else(|| {
            let wire = state
                .snapshot
                .graph
                .graph
                .edges()
                .iter()
                .find(|edge| (edge.src_port(), edge.dst_port()) == ports)
                .map(|edge| Rc::from(format!("{:?}", edge.id()).as_str()));
            shell.graph_view.selected_wire = Some(page::SelectedWireCache {
                route: Some(ports),
                graph: state.snapshot.graph.clone(),
                wire: wire.clone(),
            });
            wire
        })
    });
    let readers = shell
        .graph_view
        .live_readers
        .get_or_insert_with(|| {
            let this = cx.entity().downgrade();
            page::LiveReaderHandles {
                levels: page::node_levels(&this),
                spectrum: page::node_spectrum(&this),
            }
        })
        .clone();
    // The drag's snap guides ride the rebuild capture so the canvas paint
    // layer, a shell-free closure, can draw them above the grid; the key
    // carries their value, so each snap transition costs one rebuild.
    let guides = shell.graph_gestures.drag_guides.unwrap_or_default();
    // A card drag hides the dragged selection from the frozen cached paint —
    // the hot layer paints those entities at the live offset. The capture
    // refreshes on every rebuild, and the key's drag flag guarantees a
    // rebuild exactly at the gesture's start and end.
    let drag_hidden: Vec<moiren_core::graph::NodeId> = if shell.graph_gestures.node_drag.is_some() {
        shell.selection.nodes.iter().copied().collect()
    } else {
        Vec::new()
    };

    // Canvas view with interaction plumbed to the shell entity; every
    // callback body lives in `interactions.rs`, one builder per field.
    let this = cx.entity();
    let canvas_view = crate::ui::pages::graph::graph_canvas_view::graph_canvas_view(
        world.clone(),
        camera,
        crate::ui::pages::graph::graph_canvas_view::CanvasPaintState {
            selected_nodes: selected_ids,
            fader_values: card_fader::leading(shell, cx),
            selected_wire,
            selected_port: shell.selection.port,
            guides,
            drag_hidden,
            application_scroll: shell.graph_view.application_scroll.snapshot(),
            media_scroll: shell.graph_view.media_scroll.snapshot(),
            // A track drag-sort past its threshold empties the dragged
            // row's slot in the cached paint; the hot layer paints the
            // ghost. The key carries the gesture's identity, so the capture
            // refreshes exactly at its start and end.
            media_drag: shell
                .graph_gestures
                .media
                .as_ref()
                .filter(|gesture| gesture.moved)
                .map(|gesture| (gesture.node, gesture.from)),
        },
        crate::ui::pages::graph::graph_canvas_view::CanvasCallbacks {
            focus: shell.graph_view.focus.clone(),
            connection: shell.graph_gestures.connection_drag.map(|drag| {
                (
                    drag.port,
                    drag.cursor,
                    drag.detached.map(|picked| picked.destination),
                )
            }),
            node_levels: readers.levels,
            node_spectrum: readers.spectrum,
            on_port_down: interactions::port_down(&this, &world),
            on_connection_move: interactions::connection_move(&this),
            on_port_up: interactions::port_up(&this),
            on_knob_down: interactions::knob_down(&this, &world),
            on_matrix_cell: interactions::matrix_cell(&this, &world),
            on_chip: interactions::chip(&this, &world),
            on_app_row: virtual_apps::press(&this),
            on_app_release: virtual_apps::release(&this),
            on_record: interactions::record(&this, &world),
            on_media_control: media::card::press(&this, &world),
            on_media_handle: media::card::handle_press(&this),
            on_media_release: media::card::release(&this),
            on_media_seek_press: media::seek::press(&this),
            on_media_seek_release: media::seek::release(&this),
            on_badge: interactions::badge(&this, &world),
            on_expand: interactions::expand(&this, &world),
            on_delete: interactions::delete(&this),
            on_cancel: interactions::cancel(&this),
            on_drop_node: interactions::drop_node(&this),
            on_drop_plugin: interactions::drop_plugin(&this),
            on_background_down: interactions::background_down(&this),
            on_canvas_mouse_move: interactions::background_move(&this),
            on_zoom: interactions::zoom(&this),
            on_scroll: scroll::handler(&this),
            on_select_node: interactions::select_node(&this, &world),
            on_select_wire: interactions::select_wire(&this),
            on_camera_fit: interactions::camera_fit(&this, &world),
        },
        // Shared with the meter frame: its overlay repaints bars at this
        // frame's geometry between cache rebuilds.
        shell.graph_view.canvas_frame.clone(),
        &shell.graph_view.overlays,
        shell.graph_view.shapes.clone(),
    );

    div()
        .id("graph-page")
        .size_full()
        .flex()
        .min_h_0()
        .min_w_0()
        .overflow_hidden()
        .child(
            // Row-reversed so the canvas leads the DOM: gpui has no z-index,
            // and the library's protruding handle must paint above the canvas.
            div()
                .relative()
                .flex()
                .flex_row_reverse()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .child(
                    div()
                        .id("graph-canvas-host")
                        .relative()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .child(canvas_view)
                        .child(editing_toolbar(shell, &this)),
                )
                .child(sidebar::library_host(shell, window, cx)),
        )
        .gpui_test_observe()
        .into_any_element()
}

fn editing_toolbar(shell: &StudioShell, this: &Entity<StudioShell>) -> impl IntoElement {
    use controls::*;
    let mut view = div()
        .absolute()
        .top(px(theme::HUD_INSET))
        .left(px(theme::HUD_INSET))
        .flex()
        .items_center()
        .gap(px(theme::SPACE_1))
        .p(px(theme::SPACE_1))
        .rounded(px(theme::RADIUS_MD))
        .bg(theme::surface::PANEL)
        .border_1()
        .border_color(theme::border::DEFAULT)
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        // The meter frame paints around this rect (it is a later sibling of
        // the cached panel, so live bars would otherwise cover the HUD).
        .child(shell.graph_view.overlays.probe("toolbar"));
    for (id, name, icon, hand) in [
        ("tool-select", t!("Select"), ActionIcon::Cursor, false),
        ("tool-hand", t!("Hand"), ActionIcon::HandMove, true),
    ] {
        let this = this.clone();
        view = view.child(
            button(id, name)
                .icon(icon)
                .icon_only()
                .variant(ButtonVariant::Ghost)
                .choice(shell.graph_gestures.hand_tool == hand)
                .on_click(move |_, _, cx| {
                    this.update(cx, |s, cx| {
                        s.graph_gestures.hand_tool = hand;
                        cx.notify();
                    })
                }),
        );
    }
    view = view.child(
        div()
            .flex_none()
            .w(px(theme::HAIRLINE_W))
            .h(px(16.))
            .mx(px(theme::SPACE_0_5))
            .rounded_full()
            .bg(theme::border::DEFAULT),
    );
    // Zoom-out · readout · zoom-in reads as a stepper around the percentage;
    // the readout's width is pinned so the stepper never reflows.
    let zoom_step = |id: &'static str, icon: ActionIcon, name: SharedString, factor: f32| {
        button(id, name).icon(icon).icon_only().on_click({
            let this = this.clone();
            move |_, _, cx: &mut App| {
                this.update(cx, |s, cx| {
                    s.graph_view
                        .camera
                        .zoom_around_center(s.graph_view.canvas_size, factor);
                    cx.notify();
                })
            }
        })
    };
    view = view.child(zoom_step(
        "zoom-out",
        ActionIcon::ZoomOut,
        t!("Zoom out").into(),
        1. / 1.1,
    ));
    view = view.child(
        div()
            .min_w(px(44.))
            .flex()
            .justify_center()
            // Mono digits: the percentage holds its width as the zoom
            // steps, so the stepper around it never reflows.
            .child(
                label(format!(
                    "{}%",
                    (shell.graph_view.camera.zoom * 100.).round() as i32
                ))
                .font_family(theme::FONT_MONO),
            ),
    );
    view = view.child(zoom_step(
        "zoom-in",
        ActionIcon::ZoomIn,
        t!("Zoom in").into(),
        1.1,
    ));
    view.child(button("zoom-fit", t!("Fit")).on_click({
        let this = this.clone();
        move |_, _, cx| {
            this.update(cx, |s, cx| {
                s.graph_view.camera.adjusted = false;
                cx.notify();
            })
        }
    }))
}
