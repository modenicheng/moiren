//! Visibility-scoped readings of attenuation applied by running dynamics nodes.
use std::{collections::BTreeMap, time::Instant};

use moiren_core::graph::NodeId;
use moiren_engine::host::{
    ManagedPointSubscription, ManagedReductionSource, ManagedReductionSubscription,
    SubscriptionError,
};
use moiren_engine::processor::DynamicsPoint;

use super::STALE_AFTER;
use crate::service::{AppSnapshot, SessionGeneration, SessionPhase};

/// Own one on the graph monitoring path and poll on the UI thread.
#[derive(Default)]
pub struct NodeReductions(Readings);

/// Detector peak amplitude, demanded by the Ducker numeric readout.
#[derive(Default)]
pub struct DetectorLevels(Readings);

#[derive(Default)]
struct Readings {
    generation: Option<SessionGeneration>,
    last_poll: Option<Instant>,
    nodes: BTreeMap<NodeId, NodeReading>,
}

struct NodeReading {
    source: ManagedReductionSource,
    subscription: ManagedReductionSubscription,
    observed: Option<(f32, Instant)>,
    points: Option<ManagedPointSubscription>,
    point: Option<(DynamicsPoint, Instant)>,
    visible: bool,
}

impl NodeReductions {
    /// Reconcile the complete visible node set and poll for fresh readings.
    /// Pass an empty set on page exit, window hide or minimization. A node
    /// omitted after scrolling offscreen releases its demand in this call.
    /// Returns whether a displayed reading changed.
    pub(crate) fn update(
        &mut self,
        snapshot: &AppSnapshot,
        visible: impl IntoIterator<Item = NodeId>,
    ) -> bool {
        self.0
            .update(snapshot, visible, ManagedReductionSource::subscribe, true)
    }

    /// Never construct a work point from two independently polled meters.
    pub(crate) fn point(&self, id: NodeId) -> Option<DynamicsPoint> {
        let node = self.0.nodes.get(&id)?;
        let (point, at) = node.point?;
        (at.elapsed() < STALE_AFTER && node.points.as_ref()?.publisher_present()).then_some(point)
    }

    /// Positive attenuation in dB. `Some(0.0)` is a measured block with
    /// unity dynamics gain. `None` means no recent confirmed reading.
    pub(crate) fn reading_db(&self, id: NodeId) -> Option<f32> {
        self.0.nodes.get(&id)?.fresh(Instant::now())
    }
}

impl DetectorLevels {
    pub(crate) fn update(
        &mut self,
        snapshot: &AppSnapshot,
        visible: impl IntoIterator<Item = NodeId>,
    ) -> bool {
        self.0.update(
            snapshot,
            visible,
            ManagedReductionSource::subscribe_detector_level,
            false,
        )
    }

    pub(crate) fn amplitude(&self, id: NodeId) -> Option<f32> {
        self.0.nodes.get(&id)?.fresh(Instant::now())
    }
}

impl Readings {
    fn update(
        &mut self,
        snapshot: &AppSnapshot,
        visible: impl IntoIterator<Item = NodeId>,
        subscribe: fn(
            &ManagedReductionSource,
        ) -> Result<ManagedReductionSubscription, SubscriptionError>,
        with_point: bool,
    ) -> bool {
        let now = Instant::now();
        let running = snapshot.phase == SessionPhase::Running
            && !snapshot.waiting
            && snapshot.graph.active_revision.is_some();
        let missed_poll = self
            .last_poll
            .replace(now)
            .is_some_and(|last| now.saturating_duration_since(last) >= STALE_AFTER);
        // A sample queued during a long UI stall has no trustworthy age.
        // Reopen demand so the reader waits for a publication past this poll.
        let mut changed = false;
        if !running || missed_poll || self.generation != Some(snapshot.generation) {
            changed = self
                .nodes
                .values()
                .any(|node| node.observed.is_some() || node.point.is_some());
            self.nodes.clear();
            self.generation = Some(snapshot.generation);
        }
        if !running {
            return changed;
        }

        for id in visible {
            let Some(source) = snapshot.signal_topics.node_reductions.get(&id) else {
                continue;
            };
            if !snapshot
                .graph
                .graph
                .get_node(id)
                .is_ok_and(|node| node.kind() == source.kind())
            {
                continue;
            }
            if self
                .nodes
                .get(&id)
                .is_some_and(|node| node.source != *source)
            {
                changed |= self
                    .nodes
                    .remove(&id)
                    .is_some_and(|node| node.observed.is_some() || node.point.is_some());
            }
            if let std::collections::btree_map::Entry::Vacant(entry) = self.nodes.entry(id)
                && let Ok(subscription) = subscribe(source)
            {
                entry.insert(NodeReading {
                    source: source.clone(),
                    subscription,
                    observed: None,
                    points: None,
                    point: None,
                    visible: false,
                });
            }
            if let Some(node) = self.nodes.get_mut(&id) {
                if with_point && node.points.is_none() {
                    node.points = source.subscribe_work_point().ok();
                }
                node.visible = true;
            }
        }
        self.nodes.retain(|_, node| {
            let keep = std::mem::take(&mut node.visible);
            let before = node.observed.map(|(value, _)| value);
            let old_point = node.point.map(|(point, _)| point);
            if keep {
                if let Some(reader) = &mut node.points {
                    if let Some(sample) = reader.read_latest() {
                        node.point = sample.map(|value| (value, now));
                    } else if !reader.publisher_present()
                        || node
                            .point
                            .is_some_and(|(_, at)| now.saturating_duration_since(at) >= STALE_AFTER)
                    {
                        node.point = None;
                    }
                    changed |= old_point != node.point.map(|(point, _)| point);
                }
                if let Some(value) = node.subscription.read_latest() {
                    node.observed = Some((value, now));
                } else if node.fresh(now).is_none() {
                    node.observed = None;
                }
                changed |= before != node.observed.map(|(value, _)| value);
            } else {
                changed |= before.is_some() || old_point.is_some();
            }
            keep
        });
        changed
    }
}

impl NodeReading {
    fn fresh(&self, now: Instant) -> Option<f32> {
        let (value, observed_at) = self.observed?;
        (now.saturating_duration_since(observed_at) < STALE_AFTER
            && self.subscription.publisher_present())
        .then_some(value)
    }
}
