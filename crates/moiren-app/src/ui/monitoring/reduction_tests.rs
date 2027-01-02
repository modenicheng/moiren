use crate::service::{AppRequest, GraphEdit, Rig};
use moiren_core::graph::NodeKind;
use std::{
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

#[test]
fn graph_reduction_monitor_follows_confirmed_visible_nodes_and_expires() {
    use crate::{service::snapshot, ui::monitoring::NodeReductions};

    let mut rig = Rig::new();
    rig.start();
    let mut reductions = NodeReductions::default();
    rig.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::Limiter,
        channels: 2,
    }));
    let limiter = rig.node(NodeKind::Limiter);
    reductions.update(&snapshot(&rig.c), [limiter]);
    assert_eq!(reductions.reading_db(limiter), None);
    assert_eq!(reductions.point(limiter), None);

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
    let deadline = Instant::now() + Duration::from_secs(20);
    let live = loop {
        rig.tick();
        let snapshot = snapshot(&rig.c);
        reductions.update(&snapshot, [limiter]);
        if let (Some(db), Some(point)) = (reductions.reading_db(limiter), reductions.point(limiter))
        {
            assert!(point.input_db.abs() < 1e-4);
            assert!((point.reduction_db - 1.).abs() < 1e-4);
            assert!((db - 1.0).abs() < 1e-4, "{db}");
            break snapshot;
        }
        assert!(Instant::now() < deadline, "limiter reading never arrived");
    };

    rig.state.pause_audio.store(true, Ordering::SeqCst);
    while reductions.reading_db(limiter).is_some() || reductions.point(limiter).is_some() {
        rig.tick();
        reductions.update(&live, [limiter]);
        assert!(Instant::now() < deadline, "paused reading never expired");
    }

    reductions.update(&live, []);
    reductions.update(&live, [limiter]);
    assert_eq!(reductions.reading_db(limiter), None);
    assert_eq!(reductions.point(limiter), None);
    rig.state.pause_audio.store(false, Ordering::SeqCst);
    while reductions.reading_db(limiter).is_none() || reductions.point(limiter).is_none() {
        rig.tick();
        reductions.update(&live, [limiter]);
        assert!(Instant::now() < deadline, "resumed reading never arrived");
    }
    assert!(reductions.update(&live, []));
    assert_eq!(reductions.reading_db(limiter), None);
    assert_eq!(reductions.point(limiter), None);
}
