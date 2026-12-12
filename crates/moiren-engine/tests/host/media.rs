use super::support::*;
use moiren_core::graph::{NodeId, NodeKind, SendParams};
use moiren_engine::{
    host::*,
    media::{MediaFeed, MediaGate, MediaSettings},
    node::{DeviceOptions, OutputConfig, OutputTarget},
};
use std::io::{ErrorKind, Result};

/// The error kind of a failed `claim_feed`, without requiring a `Debug`
/// impl for the claimed feed.
fn claim_error(claim: Result<MediaFeed>) -> ErrorKind {
    claim.err().expect("claim_feed should fail").kind()
}

/// The base project keeps its input → gain → output chain, so deleting the
/// media node leaves a valid graph behind without any reconnection. The
/// playlist feeds its own sink: a sink input accepts exactly one edge.
fn media_project(buffer_frames: usize) -> (EngineProject, NodeId) {
    let (mut project, _input, _gain, _output) = project();
    let media = project
        .graph
        .create_node(NodeKind::MediaPlaylist, 1)
        .unwrap();
    project.nodes.insert(
        media,
        NodeConfig::MediaPlaylist(MediaSettings { buffer_frames }),
    );
    let playout = project.graph.create_node(NodeKind::Sink, 1).unwrap();
    project.nodes.insert(
        playout,
        NodeConfig::Output(OutputConfig {
            target: OutputTarget::Software {
                name: "media-probe".into(),
            },
            channels: 1,
            device: DeviceOptions::default(),
        }),
    );
    project
        .graph
        .connect(
            project.graph.get_node(media).unwrap().outputs()[0].id(),
            project.graph.get_node(playout).unwrap().inputs()[0].id(),
            SendParams::default(),
        )
        .unwrap();
    (project, media)
}

fn running_media_host(buffer_frames: usize) -> (EngineHost<f64>, EngineObserver, NodeId) {
    let (project, media) = media_project(buffer_frames);
    let host =
        EngineHost::<f64>::open(HostConfig::default(), project, FakeBackend::default()).unwrap();
    let observer = host.observer();
    wait(&observer, |snapshot| {
        snapshot.execution == ExecutionState::Running
    });
    (host, observer, media)
}

#[test]
fn media_feed_is_readable_right_after_initial_preparation() {
    let (_host, observer, media) = running_media_host(2048);
    let feed = observer.media_feed(media).unwrap();
    assert_eq!(
        feed.owner_generation(),
        observer.snapshot().owner_generation
    );
    assert_eq!(feed.channels(), Some(1));
    assert_eq!(feed.capacity_frames(), Some(2048));
    assert_eq!(feed.gate(), Some(MediaGate::Idle));
    assert_eq!(feed.free_frames(), Some(2048));
    assert_eq!(feed.played_frames(), Some(0));
    assert_eq!(feed.underruns(), Some(0));
    let claim = feed.claim_feed().unwrap();
    assert_eq!(claim.channels(), 1);
    assert_eq!(claim.capacity_frames(), 2048);
    // While claimed, the read-only queries stop reporting.
    assert_eq!(feed.channels(), None);
    assert_eq!(feed.capacity_frames(), None);
}

#[test]
fn compatible_update_keeps_the_media_ring_and_preserves_pushed_samples() {
    let (host, observer, media) = running_media_host(2048);
    let initial_generation = observer.snapshot().owner_generation;
    let mut feed = observer.media_feed(media).unwrap().claim_feed().unwrap();
    assert_eq!(feed.gate(), MediaGate::Idle);
    // Nothing drains while Idle, so these samples sit in the ring across the
    // update.
    assert_eq!(feed.push_interleaved(&[0.25; 64]), 64);
    let edit = host
        .control()
        .edit(|project| {
            let node = project.graph.create_node(NodeKind::Gain, 1)?;
            project
                .nodes
                .insert(node, NodeConfig::Gain { initial: 0.5 });
            Ok(())
        })
        .unwrap();
    assert!(matches!(edit.wait(TIMEOUT), EditOutcome::Activated { .. }));
    assert_eq!(observer.snapshot().owner_generation, initial_generation);
    // The endpoint survived the update: the same slot still refuses a second
    // claim on the already leased feed.
    let fresh = observer.media_feed(media).unwrap();
    assert_eq!(claim_error(fresh.claim_feed()), ErrorKind::WouldBlock);
    // Consumption starts only after the gate flip, so every counted frame was
    // queued before the update and is played by the transferred RT source:
    // the ring was reused, not rebuilt.
    feed.set_gate(MediaGate::Playing);
    wait_until(
        "media samples were not consumed after the update",
        TIMEOUT,
        || (feed.played_frames() >= 64).then_some(()),
    );
}

#[test]
fn structural_media_change_replaces_the_endpoint_and_revokes_old_handles() {
    let (host, observer, media) = running_media_host(2048);
    let old = observer.media_feed(media).unwrap();
    assert_eq!(old.capacity_frames(), Some(2048));
    let edit = host
        .control()
        .edit(move |project| {
            project.nodes.insert(
                media,
                NodeConfig::MediaPlaylist(MediaSettings {
                    buffer_frames: 4096,
                }),
            );
            Ok(())
        })
        .unwrap();
    assert!(matches!(edit.wait(TIMEOUT), EditOutcome::Activated { .. }));
    let current = observer.media_feed(media).unwrap();
    assert_eq!(current.capacity_frames(), Some(4096));
    // The old handle's endpoint was dropped with the structural rebuild, so
    // it reports neither the old nor the replacement's ring.
    assert_eq!(old.channels(), None);
    assert_eq!(old.capacity_frames(), None);
    assert_eq!(old.gate(), None);
    assert_eq!(old.free_frames(), None);
    assert_eq!(old.played_frames(), None);
    assert_eq!(old.underruns(), None);
    assert_eq!(claim_error(old.claim_feed()), ErrorKind::NotConnected);
    // The replacement endpoint is a fresh, claimable ring.
    let feed = current.claim_feed().unwrap();
    assert_eq!(feed.capacity_frames(), 4096);
}

#[test]
fn media_claim_is_exclusive_until_the_endpoint_is_replaced() {
    let (_host, observer, media) = running_media_host(2048);
    let feed = observer.media_feed(media).unwrap();
    let first = feed.claim_feed().unwrap();
    assert_eq!(claim_error(feed.claim_feed()), ErrorKind::WouldBlock);
    let other = observer.media_feed(media).unwrap();
    assert_eq!(claim_error(other.claim_feed()), ErrorKind::WouldBlock);
    // A claimed feed is a handout for this endpoint: the SPSC ring cannot
    // take a second producer, so no later claim can be armed while this
    // endpoint lives — even after the returned feed is dropped. Only an
    // explicit `release_feed` handback or replacing the endpoint re-arms a
    // claim; a plain drop leaves the ring without a producer for good.
    drop(first);
    assert_eq!(claim_error(feed.claim_feed()), ErrorKind::WouldBlock);
}

#[test]
fn deleting_the_media_node_prunes_its_slot_and_revokes_old_handles() {
    let (host, observer, media) = running_media_host(2048);
    let old = observer.media_feed(media).unwrap();
    let edit = host
        .control()
        .edit(move |project| {
            project.graph.remove_node(media)?;
            Ok(())
        })
        .unwrap();
    assert!(matches!(edit.wait(TIMEOUT), EditOutcome::Activated { .. }));
    wait_until("media slot was not pruned", TIMEOUT, || {
        observer.media_feed(media).is_err().then_some(())
    });
    assert_eq!(old.capacity_frames(), None);
    assert_eq!(claim_error(old.claim_feed()), ErrorKind::NotConnected);
}
