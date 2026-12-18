//! Matrix page presentation state: the session row/column port order, its
//! reconciliation against the graph, and live pointer drag-reorder state.
//! Like the mixer's strip order, the order is a shell-side convenience —
//! never part of the project document.

use moiren_core::graph::{NodeId, PortId};

/// Minimum pointer travel along the drag axis before a header press becomes a
/// live reorder instead of a port selection click.
pub(super) const DRAG_SLOP: f32 = 6.;

/// Which output port owns which matrix row and which input port owns which
/// column, in display order.
#[derive(Default)]
pub(crate) struct MatrixOrder {
    pub(crate) rows: Vec<PortId>,
    pub(crate) cols: Vec<PortId>,
    synced_revision: Option<u64>,
}

impl MatrixOrder {
    /// Returns whether the presentation order is already reconciled with
    /// `revision`, letting callers skip collecting live ports on steady frames.
    pub(crate) fn is_synced(&self, revision: u64) -> bool {
        self.synced_revision == Some(revision)
    }

    /// Reconciles the presentation order with the graph: dropped ports fall
    /// out, new ports append in graph order. Gated on the candidate revision
    /// so renders between topology edits are free.
    pub(crate) fn reconcile(&mut self, revision: u64, live_rows: &[PortId], live_cols: &[PortId]) {
        if self.is_synced(revision) {
            return;
        }
        self.synced_revision = Some(revision);
        self.rows.retain(|port| live_rows.contains(port));
        self.cols.retain(|port| live_cols.contains(port));
        for &port in live_rows {
            if !self.rows.contains(&port) {
                self.rows.push(port);
            }
        }
        for &port in live_cols {
            if !self.cols.contains(&port) {
                self.cols.push(port);
            }
        }
    }

    /// Resets the presentation order (e.g. when a new project loads) so the
    /// next sync rebuilds it in graph order.
    pub(crate) fn clear(&mut self) {
        self.rows.clear();
        self.cols.clear();
        self.synced_revision = None;
    }

    /// Restores a captured presentation order (e.g. after a hide-to-tray
    /// round trip), forcing the next sync to reconcile it against the live
    /// graph.
    pub(crate) fn restore(&mut self, rows: Vec<PortId>, cols: Vec<PortId>) {
        self.rows = rows;
        self.cols = cols;
        self.synced_revision = None;
    }

    pub(super) fn slice_mut(&mut self, axis: DragAxis) -> &mut Vec<PortId> {
        match axis {
            DragAxis::Row => &mut self.rows,
            DragAxis::Column => &mut self.cols,
        }
    }

    pub(super) fn contains(&self, axis: DragAxis, port: PortId) -> bool {
        match axis {
            DragAxis::Row => self.rows.contains(&port),
            DragAxis::Column => self.cols.contains(&port),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DragAxis {
    Row,
    Column,
}

/// Live pointer drag on a matrix row or column header. The dragged header and
/// its entire row/column track the pointer directly; crossing a neighbor's
/// midpoint immediately moves the port into that slot so the rest of the grid
/// springs out of the way in real time.
#[derive(Clone, Copy, Debug)]
pub(super) struct ActiveDrag {
    pub(super) axis: DragAxis,
    pub(super) port: PortId,
    pub(super) node: NodeId,
    press_pos: f32,
    initial_slot_pos: f32,
    current_pos: f32,
    pitch: f32,
    pub(super) moved: bool,
}

impl ActiveDrag {
    pub(super) fn start(
        axis: DragAxis,
        port: PortId,
        node: NodeId,
        press_pos: f32,
        slot_index: usize,
        pitch: f32,
    ) -> Self {
        Self {
            axis,
            port,
            node,
            press_pos,
            initial_slot_pos: slot_index as f32 * pitch,
            current_pos: press_pos,
            pitch,
            moved: false,
        }
    }

    /// Updates pointer travel along the drag axis and reorders `order` in place
    /// whenever the dragged slot crosses into a new index. Returns `true` when
    /// visual state changed and a repaint is needed.
    pub(super) fn update(&mut self, pointer_pos: f32, order: &mut Vec<PortId>) -> bool {
        self.current_pos = pointer_pos;
        let delta = self.current_pos - self.press_pos;
        if !self.moved {
            if delta.abs() < DRAG_SLOP {
                return false;
            }
            self.moved = true;
        }
        if order.len() <= 1 || self.pitch <= 0. {
            return true;
        }
        let visual = self.visual_pos(order.len());
        let target = ((visual / self.pitch).round() as usize).min(order.len() - 1);
        reorder_to(order, self.port, target);
        true
    }

    /// Current track coordinate of the dragged row/column in grid space,
    /// clamped to the grid's bounds.
    pub(super) fn visual_pos(&self, slot_count: usize) -> f32 {
        let max = slot_count.saturating_sub(1) as f32 * self.pitch;
        (self.initial_slot_pos + (self.current_pos - self.press_pos)).clamp(0., max)
    }

    /// True once the press has crossed [`DRAG_SLOP`] and is actively dragging
    /// `port` along `axis`.
    pub(super) fn is_dragging(&self, axis: DragAxis, port: PortId) -> bool {
        self.moved && self.axis == axis && self.port == port
    }
}

/// Moves `port` to `target_index`, shifting the ports between its old and new
/// indices around it. Unknown ports or no-op moves leave `order` unchanged.
pub(super) fn reorder_to(order: &mut Vec<PortId>, port: PortId, target_index: usize) -> bool {
    let Some(from) = order.iter().position(|entry| *entry == port) else {
        return false;
    };
    let slot = target_index.min(order.len().saturating_sub(1));
    if from == slot {
        return false;
    }
    order.remove(from);
    order.insert(slot, port);
    true
}

#[cfg(test)]
mod tests {
    use super::{ActiveDrag, DragAxis, MatrixOrder, PortId, reorder_to};
    use moiren_core::graph::NodeId;

    /// `PortId` and `NodeId` fields are private to moiren-core, so harvest real
    /// ids from one throwaway graph.
    fn port_ids(count: usize) -> (NodeId, Vec<PortId>) {
        let mut graph = moiren_core::graph::LogicalGraph::new();
        let mut ports = Vec::new();
        let mut first_node = None;
        while ports.len() < count {
            let node = graph
                .create_node(moiren_core::graph::NodeKind::Gain, 2)
                .unwrap();
            first_node.get_or_insert(node);
            ports.push(graph.get_node(node).unwrap().outputs()[0].id());
        }
        (first_node.unwrap(), ports)
    }

    #[test]
    fn reorder_moves_port_into_the_target_index() {
        let (_, ports) = port_ids(3);
        let [a, b, c] = ports.as_slice() else {
            unreachable!()
        };
        let mut order = vec![*a, *b, *c];
        assert!(reorder_to(&mut order, *a, 1));
        assert_eq!(order, vec![*b, *a, *c]);

        let mut order = vec![*a, *b, *c];
        assert!(reorder_to(&mut order, *a, 2));
        assert_eq!(order, vec![*b, *c, *a]);

        let mut order = vec![*a, *b, *c];
        assert!(reorder_to(&mut order, *c, 0));
        assert_eq!(order, vec![*c, *a, *b]);

        // No-op and unknown port return false without mutating.
        assert!(!reorder_to(&mut order, *c, 0));
        let ghost = port_ids(1).1[0];
        assert!(!reorder_to(&mut order, ghost, 1));
        assert_eq!(order, vec![*c, *a, *b]);
    }

    #[test]
    fn live_drag_respects_slop_and_reorders_as_midpoints_cross() {
        let (node, ports) = port_ids(3);
        let [a, b, c] = ports.as_slice() else {
            unreachable!()
        };
        let mut order = vec![*a, *b, *c];
        let mut drag = ActiveDrag::start(DragAxis::Column, *a, node, 50., 0, 100.);

        // Small jitter stays a click, not a drag.
        assert!(!drag.update(54., &mut order));
        assert!(!drag.moved);
        assert_eq!(order, vec![*a, *b, *c]);

        // Past slop but before neighbor midpoint: dragging visually, order unchanged.
        assert!(drag.update(80., &mut order));
        assert!(drag.moved);
        assert_eq!(drag.visual_pos(order.len()), 30.);
        assert_eq!(order, vec![*a, *b, *c]);

        // Cross first neighbor midpoint (> 50px): swaps immediately.
        assert!(drag.update(110., &mut order));
        assert_eq!(order, vec![*b, *a, *c]);

        // Drag far past the right edge: clamps to the last slot.
        assert!(drag.update(450., &mut order));
        assert_eq!(drag.visual_pos(order.len()), 200.);
        assert_eq!(order, vec![*b, *c, *a]);
    }

    #[test]
    fn reconcile_retains_custom_order_drops_removed_and_appends_new() {
        let (_, ports) = port_ids(4);
        let [a, b, c, d] = ports.as_slice() else {
            unreachable!()
        };
        let mut order = MatrixOrder::default();
        order.reconcile(1, &[*a, *b, *c], &[]);
        reorder_to(&mut order.rows, *c, 0);
        assert_eq!(order.rows, vec![*c, *a, *b]);

        // Same revision is a no-op.
        order.reconcile(1, &[*a, *b, *d], &[]);
        assert_eq!(order.rows, vec![*c, *a, *b]);

        // Next revision drops `b` and appends `d` while preserving `[c, a]`.
        order.reconcile(2, &[*a, *c, *d], &[]);
        assert_eq!(order.rows, vec![*c, *a, *d]);
    }
}
