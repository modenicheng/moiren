//! Visibility-scoped readings of attenuation applied by running dynamics nodes.
use std::{collections::BTreeMap, time::Instant};

use moiren_core::graph::NodeId;
use moiren_engine::host::{ManagedReductionSource, ManagedReductionSubscription};

use super::STALE_AFTER;
use crate::service::{AppSnapshot, SessionGeneration, SessionPhase};

/// Own one on the graph monitoring path and poll on the UI thread.
#[derive(Default)]
pub struct NodeReductions {
    generation: Option<SessionGeneration>,
    last_poll: Option<Instant>,
    nodes: BTreeMap<NodeId, NodeReading>,
}

struct NodeReading {
    source: ManagedReductionSource,
    subscription: ManagedReductionSubscription,
    observed: Option<(f32, Instant)>,
    visible: bool,
}

impl NodeReductions {
    /// Reconcile the complete visible node set and poll for fresh readings.
    /// Pass an empty set on page exit, window hide or minimization. A node
    /// omitted after scrolling offscreen releases its demand in this call.
    /// Returns whether a displayed reading changed.
    pub fn update(
        &mut self,
        snapshot: &AppSnapshot,
        visible: impl IntoIterator<Item = NodeId>,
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
            changed = self.nodes.values().any(|node| node.observed.is_some());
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
                    .is_some_and(|node| node.observed.is_some());
            }
            if let std::collections::btree_map::Entry::Vacant(entry) = self.nodes.entry(id)
                && let Ok(subscription) = source.subscribe()
            {
                entry.insert(NodeReading {
                    source: source.clone(),
                    subscription,
                    observed: None,
                    visible: false,
                });
            }
            if let Some(node) = self.nodes.get_mut(&id) {
                node.visible = true;
            }
        }
        self.nodes.retain(|_, node| {
            let keep = std::mem::take(&mut node.visible);
            let before = node.observed.map(|(db, _)| db);
            if keep {
                if let Some(db) = node.subscription.read_latest() {
                    node.observed = Some((db, now));
                } else if node.fresh_db(now).is_none() {
                    node.observed = None;
                }
                changed |= before != node.observed.map(|(db, _)| db);
            } else {
                changed |= before.is_some();
            }
            keep
        });
        changed
    }

    /// Positive attenuation in dB. `Some(0.0)` is a measured block with
    /// unity dynamics gain. `None` means no recent confirmed reading.
    pub fn reading_db(&self, id: NodeId) -> Option<f32> {
        self.nodes.get(&id)?.fresh_db(Instant::now())
    }
}

impl NodeReading {
    fn fresh_db(&self, now: Instant) -> Option<f32> {
        let (db, observed_at) = self.observed?;
        (now.saturating_duration_since(observed_at) < STALE_AFTER
            && self.subscription.publisher_present())
        .then_some(db)
    }
}
