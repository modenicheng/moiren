//! Visibility-scoped readings of the detector source a running dynamics
//! node actually used (design 27, task 44b): the read-only observation behind
//! the inspector's "Effective source" row. Which source a node *requests*
//! lives in its settings (`SidechainSource`); which one the engine *used*
//! is published per block on the effective-source topic. The UI never derives
//! the latter from the candidate graph (FRONTEND.md §3.3: `Auto` resolving to
//! internal or external is an engine fact), and an unconnected external
//! sidechain is reported as `ExternalSilent`, never as a live feed.
//!
//! Same lifecycle as [`super::NodeReductions`]: demand only for the visible
//! set, a session-generation fence, and the shared staleness window.

use std::{collections::BTreeMap, time::Instant};

use moiren_core::graph::NodeId;
use moiren_engine::{
    host::{ManagedEffectiveSource, ManagedEffectiveSourceSubscription},
    processor::EffectiveSource,
};

use super::STALE_AFTER;
use crate::service::{AppSnapshot, SessionGeneration, SessionPhase};

/// Own one on the graph monitoring path and poll on the UI thread.
#[derive(Default)]
pub struct EffectiveSources {
    generation: Option<SessionGeneration>,
    last_poll: Option<Instant>,
    nodes: BTreeMap<NodeId, SourceReading>,
}

struct SourceReading {
    source: ManagedEffectiveSource,
    subscription: ManagedEffectiveSourceSubscription,
    observed: Option<(EffectiveSource, Instant)>,
    visible: bool,
}

impl EffectiveSources {
    /// Reconcile the complete visible node set and poll for fresh readings.
    /// Pass an empty set on page exit, window hide, minimization or a closed
    /// inspector section: a node omitted here releases its demand in this
    /// call. Returns whether a displayed reading changed.
    pub(crate) fn update(
        &mut self,
        snapshot: &AppSnapshot,
        visible: impl IntoIterator<Item = NodeId>,
    ) -> bool {
        let now = Instant::now();
        let running = snapshot.phase == SessionPhase::Running
            && !snapshot.waiting
            && snapshot.graph.active_revision.is_some();
        // A sample queued during a long UI stall has no trustworthy age:
        // reopen demand so the reader waits for a publication past this poll.
        let missed_poll = self
            .last_poll
            .replace(now)
            .is_some_and(|last| now.saturating_duration_since(last) >= STALE_AFTER);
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
            let Some(source) = snapshot.signal_topics.node_effective_sources.get(&id) else {
                continue;
            };
            // The topic belongs to a confirmed node of this kind; a node whose
            // kind changed under the same id is not the publisher's subject.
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
                entry.insert(SourceReading {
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
            let before = node.observed.map(|(value, _)| value);
            if keep {
                if let Some(value) = node.subscription.read_latest() {
                    node.observed = Some((value, now));
                } else if node.fresh(now).is_none() {
                    node.observed = None;
                }
                changed |= before != node.observed.map(|(value, _)| value);
            } else {
                changed |= before.is_some();
            }
            keep
        });
        changed
    }

    /// The source the engine last used for `id`: `None` means no recent
    /// confirmed publication (not running, unsubscribed, stalled or stale) —
    /// the inspector shows `—`, never a guess from the request.
    pub(crate) fn reading(&self, id: NodeId) -> Option<EffectiveSource> {
        self.nodes.get(&id)?.fresh(Instant::now())
    }
}

impl SourceReading {
    fn fresh(&self, now: Instant) -> Option<EffectiveSource> {
        let (value, observed_at) = self.observed?;
        (now.saturating_duration_since(observed_at) < STALE_AFTER
            && self.subscription.publisher_present())
        .then_some(value)
    }
}
