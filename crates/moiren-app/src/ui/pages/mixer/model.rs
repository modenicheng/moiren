use super::*;
use crate::service::{GraphEdit, GraphSnapshot, RequestId};
use crate::ui::editors::{
    EditSurface, SliderEdit, SliderSlot, balance_text, commit_mixer_balance, commit_mixer_gain,
    commit_node_gain, commit_node_pan, commit_send_gain, fader_rows, gain_db_text, sync_faders,
    sync_sliders, sync_value_inputs,
};
use crate::ui::inspector::dials::{clear_editing, retain_families};
use crate::ui::widgets::fader::{send_gain, send_value};
use std::collections::BTreeMap;

/// Minimum horizontal pointer travel before a strip header press becomes a
/// live reorder instead of a strip selection click.
pub(super) const STRIP_DRAG_SLOP: f32 = 6.;

pub(crate) struct MixerPresentation {
    pub order: Vec<NodeId>,
    pub faders: BTreeMap<NodeId, SliderSlot>,
    pub sends: BTreeMap<EdgeId, SliderSlot>,
    /// One cached panel host per strip (design 17's per-item split): a
    /// publish during a fader drag rebuilds only the strip whose content
    /// changed. Created and retained by [`StudioShell::sync_mixer_controls`].
    pub strips: BTreeMap<NodeId, Entity<super::page::StripPanelHost>>,
    /// The strip's routing send list's scroll container. The I/O block
    /// renders live (outside the cached body), so this handle tracks its
    /// wheel and thumb drags for the overlay bar; retained like the strip
    /// hosts. The input side has no list — one row per strip — so it keeps
    /// no scroll handle.
    pub(super) row_scrolls: BTreeMap<NodeId, RowScrolls>,
    /// The inspector's channel-strip fader row gets its own slider slot per
    /// node: the kit's `SliderState` stores the pointer-mapping bounds of
    /// whichever view registered last, so the strip's vertical fader and the
    /// inspector's vertical fader cannot share one state — the row's
    /// horizontal bounds would own the strip's vertical drag and slam it to
    /// a rail (the selected-strip -inf lock). Two slots, one snapshot: both
    /// dispatch the same edits and the published graph reconciles them,
    /// exactly like the tray flyout's own slot set.
    pub inspector_faders: BTreeMap<NodeId, SliderSlot>,
    pub send_inputs: BTreeMap<EdgeId, Entity<component::input::InputState>>,
    pub editing_send: Option<EdgeId>,
    /// Click-to-type editors for the fader dB readouts; the strip readout
    /// and the inspector Fader row share one family.
    pub value_inputs: BTreeMap<NodeId, Entity<component::input::InputState>>,
    pub editing_value: Option<NodeId>,
    pub edit_surface: EditSurface,
    /// Balance-label editors, created for stereo nodes only: the label
    /// renders only there.
    pub balance_inputs: BTreeMap<NodeId, Entity<component::input::InputState>>,
    pub editing_balance: Option<NodeId>,
    /// Gain-node "Requested" editors. Kept apart from [`Self::value_inputs`]
    /// because a Gain node also has a strip fader, and the two edit
    /// different values (`mixer.gain` vs the node's own `gain` parameter).
    pub node_gain_inputs: BTreeMap<NodeId, Entity<component::input::InputState>>,
    pub editing_node_gain: Option<NodeId>,
    /// Pan-node position editors, likewise separate from the strip fader.
    pub node_pan_inputs: BTreeMap<NodeId, Entity<component::input::InputState>>,
    pub editing_node_pan: Option<NodeId>,
    /// The open editor refused its text (Enter or blur with an entry that
    /// does not parse or lies outside its domain): the editor stays mounted
    /// on the user's text with the danger underline, and this carries the
    /// accepted range or format to show. Lifted by a valid commit, by
    /// Escape, or by moving on to another edit. One slot serves every
    /// family because only one editor is ever open: an outside press
    /// commits the previous one before a new `on_start` runs.
    pub refused_entry: Option<SharedString>,
    pub sends_collapsed: bool,
    /// The one open input dropdown (checkbox multi-select) and the input row
    /// rect it hangs from, in window pixels. `None` = every strip's dropdown
    /// is closed; opening one strip's closes the others. Dismissed by the
    /// occluding page (outside press / Escape), like the binding menu.
    pub input_popover: Option<InputPopover>,
    /// The dropdown list's scroll container (one dropdown open at a time).
    pub input_popover_scroll: ScrollHandle,
    /// The routing row the pointer is over, keyed by the strip and its edge
    /// (the same edge owns a send row on its source strip and an input row
    /// on its target strip, and they reveal independently). Drives the
    /// hover-revealed affordances that CSS pseudo-hover cannot reach across
    /// elements: a send row's dB readout and a single-input row's remove
    /// button both fade in on their row's hover.
    pub hovered_route: Option<(NodeId, EdgeId)>,
    /// The dock pane's current width, dragged on the divider from
    /// [`Self::DOCK_WIDTH`]. Session presentation state, like the collapse
    /// flags above: it is not persisted.
    pub dock_width: f32,
    /// The snapshot the controls last synced from: its graph revision and
    /// the newest request it consumed. The consumed request rides next to
    /// the revision because a slider's revision fence lifts on it — an edit
    /// the service refused leaves the revision alone, and the slider that
    /// sent it must still fall back to the published value.
    synced: Option<(u64, RequestId)>,
}

/// The mixer strip's open input dropdown: which strip it belongs to and the
/// strip's input-row rect it hangs from, in window pixels.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct InputPopover {
    pub node: NodeId,
    pub anchor: Bounds<Pixels>,
}

/// The send list's scroll container, keyed like the strip's other per-node
/// state.
#[derive(Default)]
pub(super) struct RowScrolls {
    pub send: ScrollHandle,
}

impl Default for MixerPresentation {
    fn default() -> Self {
        Self {
            dock_width: Self::DOCK_WIDTH,
            ..Self::zeroed()
        }
    }
}

impl MixerPresentation {
    pub(crate) fn fader_editor(&self, surface: EditSurface) -> Option<NodeId> {
        self.editing_value.filter(|_| self.edit_surface == surface)
    }

    pub(crate) fn balance_editor(&self, surface: EditSurface) -> Option<NodeId> {
        self.editing_balance
            .filter(|_| self.edit_surface == surface)
    }

    /// The derived-zero baseline `Default` overrides only `dock_width` on:
    /// every field spelled once so the manual default stays obviously in
    /// sync with the struct.
    fn zeroed() -> Self {
        Self {
            order: Vec::new(),
            faders: BTreeMap::new(),
            sends: BTreeMap::new(),
            strips: BTreeMap::new(),
            row_scrolls: BTreeMap::new(),
            inspector_faders: BTreeMap::new(),
            send_inputs: BTreeMap::new(),
            editing_send: None,
            value_inputs: BTreeMap::new(),
            editing_value: None,
            edit_surface: EditSurface::Strip,
            balance_inputs: BTreeMap::new(),
            editing_balance: None,
            node_gain_inputs: BTreeMap::new(),
            editing_node_gain: None,
            node_pan_inputs: BTreeMap::new(),
            editing_node_pan: None,
            refused_entry: None,
            sends_collapsed: false,
            input_popover: None,
            input_popover_scroll: ScrollHandle::default(),
            hovered_route: None,
            dock_width: 0.,
            synced: None,
        }
    }

    /// Fixed strip width; strips are not user-resizable.
    pub(crate) const STRIP_WIDTH: f32 = 160.;
    /// The dock pane's default width; the divider drag resizes it live down
    /// to one strip and up to [`Self::DOCK_MAX_FRACTION`] of the strip row.
    const DOCK_WIDTH: f32 = 360.;
    /// The dock pane may never exceed this fraction of the strip row. The
    /// pane's `max_w` enforces it in layout; the divider drag clamps to the
    /// same fraction so the drawn border tracks the cursor instead of
    /// lagging behind the cap.
    pub(crate) const DOCK_MAX_FRACTION: f32 = 0.55;

    /// Every click-to-type text editor family in one walk: the send-gain
    /// editors plus the four value families (fader readout, balance label,
    /// Gain "Requested", Pan position). [`StudioShell::typing_focus`] and
    /// the inspector panel's nested observers both consume this single list,
    /// so a newly added family cannot be wired into one enumeration site and
    /// forgotten in the other.
    pub(crate) fn text_input_entities(
        &self,
    ) -> impl Iterator<Item = &Entity<component::input::InputState>> + '_ {
        self.send_inputs
            .values()
            .chain(self.value_inputs.values())
            .chain(self.balance_inputs.values())
            .chain(self.node_gain_inputs.values())
            .chain(self.node_pan_inputs.values())
    }
}

impl StudioShell {
    pub(crate) fn sync_mixer_controls(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let snapshot = &self.state.read(cx).snapshot;
        let synced = (
            snapshot.graph.candidate_revision,
            snapshot.consumed_request_id,
        );
        if self.mixer.presentation.synced == Some(synced) {
            return;
        }
        self.mixer.presentation.synced = Some(synced);
        let graph = self.state.read(cx).snapshot.graph.clone();
        self.mixer
            .presentation
            .order
            .retain(|id| graph.node(*id).is_some());
        retain_families(&mut self.mixer.presentation.faders, |id, _| {
            graph.node(*id).is_some()
        });
        retain_families(&mut self.mixer.presentation.sends, |id, _| {
            graph.graph.get_edge(*id).is_ok()
        });
        retain_families(&mut self.mixer.presentation.send_inputs, |id, _| {
            graph.graph.get_edge(*id).is_ok()
        });
        clear_editing(&mut self.mixer.presentation.editing_send, |id| {
            graph.graph.get_edge(*id).is_ok()
        });
        // The input dropdown never outlives its strip (deleted or undone
        // away), and a hover whose edge vanished clears like the editors
        // above — the next pointer move re-arms it.
        if self
            .mixer
            .presentation
            .input_popover
            .is_some_and(|popover| graph.node(popover.node).is_none())
        {
            self.mixer.presentation.input_popover = None;
        }
        if self
            .mixer
            .presentation
            .hovered_route
            .is_some_and(|(_, id)| graph.graph.get_edge(id).is_err())
        {
            self.mixer.presentation.hovered_route = None;
        }
        // The click-to-type editor families drop their vanished members like
        // the send inputs; balance only exists for stereo nodes and the Gain
        // /Pan node fields only for their kind, mirroring the surfaces that
        // render them.
        let channels_of = |id: NodeId| {
            graph
                .graph
                .get_node(id)
                .ok()
                .map(|node| node.strip_channels())
        };
        let kind_of = |id: NodeId| graph.kind_of(id);
        retain_families(&mut self.mixer.presentation.value_inputs, |id, _| {
            graph.node(*id).is_some()
        });
        retain_families(&mut self.mixer.presentation.balance_inputs, |id, _| {
            graph.node(*id).is_some() && channels_of(*id) == Some(2)
        });
        retain_families(&mut self.mixer.presentation.node_gain_inputs, |id, _| {
            graph.node(*id).is_some() && kind_of(*id) == Some(NodeKind::Gain)
        });
        retain_families(&mut self.mixer.presentation.node_pan_inputs, |id, _| {
            graph.node(*id).is_some() && kind_of(*id) == Some(NodeKind::Pan)
        });
        clear_editing(&mut self.mixer.presentation.editing_value, |id| {
            graph.node(*id).is_some()
        });
        clear_editing(&mut self.mixer.presentation.editing_balance, |id| {
            graph.node(*id).is_some() && channels_of(*id) == Some(2)
        });
        clear_editing(&mut self.mixer.presentation.editing_node_gain, |id| {
            kind_of(*id) == Some(NodeKind::Gain)
        });
        clear_editing(&mut self.mixer.presentation.editing_node_pan, |id| {
            kind_of(*id) == Some(NodeKind::Pan)
        });
        // A refusal only belongs to an open editor: once the last family's
        // flag dropped (its target vanished), nothing is left to mark.
        if self.mixer.presentation.editing_send.is_none()
            && self.mixer.presentation.editing_value.is_none()
            && self.mixer.presentation.editing_balance.is_none()
            && self.mixer.presentation.editing_node_gain.is_none()
            && self.mixer.presentation.editing_node_pan.is_none()
        {
            self.mixer.presentation.refused_entry = None;
        }
        for node in &graph.nodes {
            if !self.mixer.presentation.order.contains(&node.id) {
                self.mixer.presentation.order.push(node.id);
            }
        }
        // One cached strip panel per node; the page splices them as siblings.
        // Created after the slider maps are synced so the panel's nested
        // observers find their entities on the first rebuild.
        self.mixer
            .presentation
            .strips
            .retain(|id, _| graph.node(*id).is_some());
        self.mixer
            .presentation
            .row_scrolls
            .retain(|id, _| graph.node(*id).is_some());
        for node in &graph.nodes {
            let id = node.id;
            self.mixer.presentation.strips.entry(id).or_insert_with(|| {
                let panel = super::page::StripPanel { id };
                let shell = cx.entity();
                cx.new(|child_cx| super::page::StripPanelHost::new(panel, shell, child_cx))
            });
            self.mixer.presentation.row_scrolls.entry(id).or_default();
        }
        sync_faders(
            window,
            cx,
            &self.state,
            &mut self.mixer.presentation.faders,
            fader_rows(&graph),
        );
        crate::ui::pages::graph::card_fader::sync(self, &graph, window, cx);
        // The inspector's fader row mirrors the snapshot through its own
        // slots; the strip's slots stay untouched by the inspector's drags.
        self.mixer
            .presentation
            .inspector_faders
            .retain(|id, _| graph.node(*id).is_some());
        sync_faders(
            window,
            cx,
            &self.state,
            &mut self.mixer.presentation.inspector_faders,
            fader_rows(&graph),
        );
        // The send family rides the same editor sync as the NodeId-keyed
        // families below; only its commit is EdgeId-addressed.
        sync_value_inputs(
            window,
            cx,
            &mut self.mixer.presentation.send_inputs,
            self.mixer.presentation.editing_send.as_ref(),
            graph
                .graph
                .edges()
                .iter()
                .map(|edge| (edge.id(), gain_db_text(edge.params().gain)))
                .collect(),
            commit_send_gain,
        );
        let sends = graph
            .graph
            .edges()
            .iter()
            .map(|edge| {
                let id = edge.id();
                (
                    id,
                    send_value(edge.params().gain),
                    Box::new(move |value: f32, graph: &GraphSnapshot| {
                        graph.graph.get_edge(id).ok().map(|edge| {
                            AppRequest::EditGraph(GraphEdit::SetSend {
                                edge: id,
                                params: SendParams {
                                    gain: send_gain(value),
                                    ..*edge.params()
                                },
                            })
                        })
                    }) as SliderEdit,
                )
            })
            .collect();
        sync_sliders(
            window,
            cx,
            &self.state,
            &mut self.mixer.presentation.sends,
            sends,
        );
        // Click-to-type editors, one family per value kind. Their text is
        // the raw editable form ("−6", "R 25") rather than the styled
        // readout, and stands down for the member being edited.
        sync_value_inputs(
            window,
            cx,
            &mut self.mixer.presentation.value_inputs,
            self.mixer.presentation.editing_value.as_ref(),
            graph
                .nodes
                .iter()
                .map(|node| (node.id, gain_db_text(node.mixer.gain)))
                .collect(),
            commit_mixer_gain,
        );
        sync_value_inputs(
            window,
            cx,
            &mut self.mixer.presentation.balance_inputs,
            self.mixer.presentation.editing_balance.as_ref(),
            graph
                .nodes
                .iter()
                .filter(|node| channels_of(node.id) == Some(2))
                .map(|node| (node.id, balance_text(node.mixer.balance)))
                .collect(),
            commit_mixer_balance,
        );
        sync_value_inputs(
            window,
            cx,
            &mut self.mixer.presentation.node_gain_inputs,
            self.mixer.presentation.editing_node_gain.as_ref(),
            graph
                .nodes
                .iter()
                .filter(|node| kind_of(node.id) == Some(NodeKind::Gain))
                .map(|node| (node.id, gain_db_text(node.gain)))
                .collect(),
            commit_node_gain,
        );
        sync_value_inputs(
            window,
            cx,
            &mut self.mixer.presentation.node_pan_inputs,
            self.mixer.presentation.editing_node_pan.as_ref(),
            graph
                .nodes
                .iter()
                .filter(|node| kind_of(node.id) == Some(NodeKind::Pan))
                .map(|node| (node.id, format!("{:+.2}", node.pan)))
                .collect(),
            commit_node_pan,
        );
    }
}

pub(super) fn reorder(order: &mut Vec<NodeId>, dragged: NodeId, target: NodeId) {
    if dragged == target || !order.contains(&dragged) || !order.contains(&target) {
        return;
    }
    order.retain(|id| *id != dragged);
    let index = order
        .iter()
        .position(|id| *id == target)
        .expect("existing reorder target");
    order.insert(index, dragged);
}

/// Live horizontal pointer drag on a mixer strip header. The dragged strip
/// tracks the pointer directly inside its section (channels or dock), and
/// crossing a neighbor's midpoint immediately shifts the section order while
/// other strips spring out of the way.
#[derive(Clone, Copy, Debug)]
pub(super) struct StripReorderDrag {
    pub(super) node: NodeId,
    pub(super) docked: bool,
    press_x: f32,
    initial_slot_x: f32,
    current_x: f32,
    pub(super) moved: bool,
}

impl StripReorderDrag {
    pub(super) fn start(node: NodeId, docked: bool, press_x: f32, slot_index: usize) -> Self {
        Self {
            node,
            docked,
            press_x,
            initial_slot_x: slot_index as f32 * MixerPresentation::STRIP_WIDTH,
            current_x: press_x,
            moved: false,
        }
    }

    pub(super) fn update(
        &mut self,
        pointer_x: f32,
        order: &mut [NodeId],
        is_docked: impl Fn(NodeId) -> bool,
    ) -> bool {
        self.current_x = pointer_x;
        let delta = self.current_x - self.press_x;
        if !self.moved {
            if delta.abs() < STRIP_DRAG_SLOP {
                return false;
            }
            self.moved = true;
        }
        let mut section: Vec<NodeId> = order
            .iter()
            .copied()
            .filter(|id| is_docked(*id) == self.docked)
            .collect();
        if section.len() <= 1 {
            return true;
        }
        let visual = self.visual_pos(section.len());
        let target = ((visual / MixerPresentation::STRIP_WIDTH).round() as usize)
            .min(section.len().saturating_sub(1));
        if let Some(from) = section.iter().position(|id| *id == self.node)
            && from != target
        {
            section.remove(from);
            section.insert(target, self.node);
            let mut next = section.into_iter();
            for slot in order.iter_mut() {
                if is_docked(*slot) == self.docked
                    && let Some(updated) = next.next()
                {
                    *slot = updated;
                }
            }
        }
        true
    }

    pub(super) fn visual_pos(&self, slot_count: usize) -> f32 {
        let max = slot_count.saturating_sub(1) as f32 * MixerPresentation::STRIP_WIDTH;
        (self.initial_slot_x + (self.current_x - self.press_x)).clamp(0., max)
    }

    pub(super) fn is_dragging(&self, id: NodeId) -> bool {
        self.moved && self.node == id
    }
}
