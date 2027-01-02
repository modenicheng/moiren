//! The inspector's effective-source monitor (design 27, task 44b): the same
//! visible-set lifecycle as the reduction monitor, over the service's
//! `node_effective_sources` topics. The reading is the engine's answer — the
//! default `Auto` request observes `Internal` with nothing wired and flips to
//! `External` once a feed lands on the sidechain input — never a guess from
//! the candidate graph, and it lapses when the stream stops publishing.

use crate::service::{AppRequest, GraphEdit, Rig};
use crate::ui::monitoring::EffectiveSources;
use moiren_core::graph::{NodeId, NodeKind};
use moiren_engine::processor::EffectiveSource;
use std::{
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

/// A running rig whose Limiter sits in the tone path, with a sidechain
/// input nobody feeds yet.
fn rig_with_limiter() -> Rig {
    let mut rig = Rig::new();
    rig.start();
    rig.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Limiter,
        channels: 2,
    }));
    let limiter = rig.node(NodeKind::Limiter);
    let graph = rig.c.graph.snapshot().graph;
    let source = rig.node(NodeKind::Source);
    let sink = rig.node(NodeKind::Sink);
    let edge = graph
        .edges()
        .iter()
        .find(|edge| edge.dst() == sink)
        .unwrap();
    rig.request(AppRequest::EditGraph(GraphEdit::Disconnect(edge.id())));
    for (from, to) in [(source, limiter), (limiter, sink)] {
        rig.request(AppRequest::EditGraph(GraphEdit::Connect {
            source: graph.get_node(from).unwrap().outputs()[0].id(),
            destination: graph.get_node(to).unwrap().inputs()[0].id(),
        }));
    }
    rig.request(AppRequest::ApplyGraph);
    rig
}

/// Ticks the rig, polling the monitor for `limiter`, until it reads
/// `expected`; returns the snapshot the reading was taken against.
fn settle(
    rig: &mut Rig,
    sources: &mut EffectiveSources,
    limiter: NodeId,
    deadline: Instant,
    expected: EffectiveSource,
) -> crate::service::AppSnapshot {
    loop {
        rig.tick();
        let snapshot = crate::service::snapshot(&rig.c);
        sources.update(&snapshot, [limiter]);
        if sources.reading(limiter) == Some(expected) {
            return snapshot;
        }
        assert!(
            Instant::now() < deadline,
            "effective source never became {expected:?}: {:?}",
            snapshot.graph.last_error
        );
    }
}

#[test]
fn effective_source_monitor_reads_the_engine_and_expires_with_the_stream() {
    let mut rig = rig_with_limiter();
    let limiter = rig.node(NodeKind::Limiter);
    let mut sources = EffectiveSources::default();
    let deadline = Instant::now() + Duration::from_secs(20);

    // A fresh subscription only counts publications after it: nothing is
    // read off the candidate graph before the engine has answered.
    sources.update(&crate::service::snapshot(&rig.c), [limiter]);
    assert_eq!(sources.reading(limiter), None);
    let internal = settle(
        &mut rig,
        &mut sources,
        limiter,
        deadline,
        EffectiveSource::Internal,
    );
    assert_eq!(sources.reading(limiter), Some(EffectiveSource::Internal));

    // Hiding releases the demand and the reading in the same call, and a
    // re-shown node waits for a fresh publication instead of replaying.
    assert!(sources.update(&internal, []));
    assert_eq!(sources.reading(limiter), None);
    sources.update(&internal, [limiter]);
    assert_eq!(sources.reading(limiter), None);

    // A feed on the sidechain input flips the Auto observation to External.
    let source = rig.node(NodeKind::Source);
    let graph = rig.c.graph.snapshot().graph;
    rig.request(AppRequest::EditGraph(GraphEdit::Connect {
        source: graph.get_node(source).unwrap().outputs()[0].id(),
        destination: graph.get_node(limiter).unwrap().inputs()[1].id(),
    }));
    rig.request(AppRequest::ApplyGraph);
    let external = settle(
        &mut rig,
        &mut sources,
        limiter,
        deadline,
        EffectiveSource::External,
    );
    assert_eq!(sources.reading(limiter), Some(EffectiveSource::External));

    // Paused: no block publishes, so the reading lapses within the stale
    // window even though the snapshot still says the session runs.
    rig.state.pause_audio.store(true, Ordering::SeqCst);
    while sources.reading(limiter).is_some() {
        rig.tick();
        sources.update(&external, [limiter]);
        assert!(Instant::now() < deadline, "paused reading never expired");
    }
    rig.state.pause_audio.store(false, Ordering::SeqCst);
    settle(
        &mut rig,
        &mut sources,
        limiter,
        deadline,
        EffectiveSource::External,
    );
    assert_eq!(sources.reading(limiter), Some(EffectiveSource::External));
}

#[test]
fn a_node_without_a_topic_or_of_another_kind_is_never_demanded() {
    let mut rig = rig_with_limiter();
    let limiter = rig.node(NodeKind::Limiter);
    let mut sources = EffectiveSources::default();
    let deadline = Instant::now() + Duration::from_secs(20);
    settle(
        &mut rig,
        &mut sources,
        limiter,
        deadline,
        EffectiveSource::Internal,
    );
    // The Gain node has no effective-source topic: demanding it changes
    // nothing and reads nothing, and the limiter keeps its reading.
    rig.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Gain,
        channels: 2,
    }));
    let gain = rig.node(NodeKind::Gain);
    let snapshot = crate::service::snapshot(&rig.c);
    sources.update(&snapshot, [limiter, gain]);
    assert_eq!(sources.reading(gain), None);
    assert_eq!(sources.reading(limiter), Some(EffectiveSource::Internal));
    // Dropping the limiter from the visible set releases it, even though
    // the Gain node is still demanded.
    assert!(
        sources.update(&snapshot, [gain]),
        "a released reading is a displayed change"
    );
    assert_eq!(sources.reading(limiter), None);
}
