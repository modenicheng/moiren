//! Tests for the token-gated snapshot publisher.
use super::*;

use moiren_core::graph::{NodeId, NodeKind};

fn running_context() -> ServiceContext {
    let mut c = ServiceContext::default();
    let spec = SessionSpec {
        source: InputSelection::Physical {
            endpoint_id: "probe-input".into(),
        },
        output_endpoint_id: "probe-output".into(),
        gain: 1.0,
        pan: 0.0,
        max_block_frames: 64,
    };
    let generation = c.core.start(spec).expect("probe spec validates");
    c.core.managed_execution(generation, true, None);
    c
}

#[test]
fn snapshot_elapsed_is_quantized_to_whole_seconds() {
    let c = running_context();
    let first = snapshot(&c);
    assert_eq!(first.phase, SessionPhase::Running);
    assert_eq!(
        first.elapsed.subsec_nanos(),
        0,
        "sub-second precision would churn every publish while running"
    );
}

#[test]
fn same_second_snapshots_are_equal_for_publish_dedup() {
    let c = running_context();
    // Fresh graph Arcs must compare by content so an unchanged topology
    // keeps equality across snapshot builds.
    let first = snapshot(&c);
    let second = snapshot(&c);
    assert_eq!(first, second);
}

fn probe_session() -> SessionSpec {
    SessionSpec {
        source: InputSelection::Tone {
            frequency_hz: 440.0,
        },
        output_endpoint_id: "render".into(),
        gain: 1.0,
        pan: 0.0,
        max_block_frames: 256,
    }
}

/// A landed analysis must bump the publish revision exactly once (so the
/// loop rebuilds while the result is fresh) and ride the next snapshot's
/// media card for the highlighted track.
#[test]
fn a_landed_analysis_bumps_the_revision_and_rides_the_media_card() {
    let mut c = ServiceContext::default();
    // One media node with one track, and the console highlight on it (the
    // way a stopped line does through Select).
    c.graph
        .edit(GraphEdit::AddNode {
            kind: NodeKind::MediaPlaylist,
            channels: 2,
        })
        .expect("the media node is accepted");
    let node = c
        .graph
        .snapshot_ref()
        .nodes
        .iter()
        .find(|state| state.media.is_some())
        .expect("the media node published")
        .id;
    let path = std::path::PathBuf::from("C:/music/tone.mp3");
    c.graph
        .edit(GraphEdit::EditMedia {
            node,
            edit: MediaEdit::AddTracks {
                playlist: 0,
                tracks: vec![Track {
                    path: path.clone(),
                    title: "tone".into(),
                    duration_secs: None,
                }],
                at: None,
            },
        })
        .expect("the track edit is accepted");
    c.media_playback
        .action(node, MediaAction::Select(0), c.graph.snapshot_ref(), false);

    let published = snapshot(&c);
    assert!(
        published.graph.media[0].analysis.is_none(),
        "nothing is analyzed yet"
    );

    let before = snapshot_revision(&c);
    c.media_analysis.insert(
        path.clone(),
        Some("artist".into()),
        vec![7; WAVE_COLUMNS],
        None,
    );
    assert_ne!(
        snapshot_revision(&c),
        before,
        "a landed analysis must bump the revision"
    );
    let published = snapshot(&c);
    let analysis = published.graph.media[0]
        .analysis
        .as_ref()
        .expect("the card carries the analysis");
    assert_eq!(analysis.artist.as_deref(), Some("artist"));
    assert_eq!(analysis.peaks.len(), WAVE_COLUMNS);
    assert_eq!(analysis.peaks[0], 7);
    assert_eq!(analysis.cover, None);
}

/// Reports the context's snapshot-build counter every service round.
/// `is_drained == false` keeps the loop cycling on its 10 ms cadence
/// without any signal demand, so the test observes pure idle rounds.
struct BuildProbeDriver {
    builds: std::sync::mpsc::SyncSender<u64>,
    exiting: bool,
}
impl ServiceDriver for BuildProbeDriver {
    fn request(&mut self, c: &mut ServiceContext, _: &mut JobPool, request: AppRequest) {
        // The probe applies exactly one domain change so the test can
        // watch a real content change propagate to the publication.
        if let AppRequest::SetLatencyProfile(profile) = request {
            c.latency_profile = profile;
        }
    }
    fn poll(&mut self, c: &mut ServiceContext, _: &mut JobPool, _: RoundBudget) {
        let _ = self
            .builds
            .try_send(c.snapshot_builds.load(std::sync::atomic::Ordering::Relaxed));
    }
    fn begin_exit(&mut self, _: &mut ServiceContext, _: &mut JobPool) {
        self.exiting = true;
    }
    fn is_drained(&self) -> bool {
        // Undrained keeps the loop cycling on its 10 ms cadence without
        // demand; exit must still be able to retire the service.
        self.exiting
    }
}

fn collect_rounds(
    receiver: &std::sync::mpsc::Receiver<u64>,
    count: usize,
    timeout: Duration,
) -> Vec<u64> {
    let deadline = std::time::Instant::now() + timeout;
    let mut rounds = Vec::with_capacity(count);
    while rounds.len() < count {
        let remaining = deadline
            .checked_duration_since(std::time::Instant::now())
            .unwrap_or_default();
        assert!(
            !remaining.is_zero(),
            "service loop stopped reporting rounds: {rounds:?}"
        );
        match receiver.recv_timeout(remaining) {
            Ok(builds) => rounds.push(builds),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                panic!("no round report within budget: {rounds:?}")
            }
            Err(error) => panic!("service loop disconnected: {error}: {rounds:?}"),
        }
    }
    rounds
}

/// B-1 regression: rounds whose inputs did not change must not rebuild
/// (and republish) the snapshot at all; a real change must rebuild and
/// reach the published snapshot.
#[test]
fn service_loop_skips_snapshot_rebuilds_while_inputs_unchanged() {
    let (builds_tx, builds_rx) = std::sync::mpsc::sync_channel(256);
    let runtime = ServiceRuntime::spawn_with_driver(BuildProbeDriver {
        builds: builds_tx,
        exiting: false,
    })
    .unwrap();
    let handle = runtime.handle();
    // Steady run: every report carries the same build count. The old
    // build-and-compare loop incremented it on every round.
    let steady = collect_rounds(&builds_rx, 10, Duration::from_secs(5));
    let baseline = steady[0];
    assert!(
        steady.iter().all(|&builds| builds == baseline),
        "unchanged rounds must skip snapshot rebuilds: {steady:?}"
    );
    // A real change: the request round rebuilds exactly once and the
    // published snapshot carries it to the UI.
    handle
        .try_request(AppRequest::SetLatencyProfile(AudioLatencyProfile::Low))
        .unwrap();
    let mut rebuilt = None;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while rebuilt.is_none() {
        let remaining = deadline
            .checked_duration_since(std::time::Instant::now())
            .unwrap_or_default();
        assert!(!remaining.is_zero(), "the edit never rebuilt the snapshot");
        match builds_rx.recv_timeout(remaining) {
            Ok(builds) if builds > baseline => rebuilt = Some(builds),
            Ok(_) => continue,
            Err(error) => panic!("service loop disconnected: {error}"),
        }
    }
    let rebuilt = rebuilt.expect("edit rebuild observed");
    // The round's publish lands right after the poll report above, so
    // wait for it instead of racing the snapshot slot read.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        assert!(
            std::time::Instant::now() < deadline,
            "the rebuilt snapshot never reached the UI"
        );
        if handle.try_snapshot().unwrap().latency_profile == AudioLatencyProfile::Low {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    // And the loop falls silent again until the next real change.
    let steady = collect_rounds(&builds_rx, 10, Duration::from_secs(5));
    assert!(
        steady.iter().all(|&builds| builds == rebuilt),
        "rounds after the change must skip snapshot rebuilds again: {steady:?}"
    );
    crate::test_harness::finish_service(runtime);
}

/// Drives one missing-file observation into an otherwise idle loop. The setup
/// round seeds a media node with one track (published along with the graph
/// edit); a later round only marks that track missing, so every other snapshot
/// input is unchanged and only the playback-line token can make the loop
/// publish the row warning.
struct MissingProbeDriver {
    /// The media node, once the setup round created it.
    node: Option<NodeId>,
    /// Whether the one missing observation has been fed.
    fed: bool,
    exiting: bool,
}
impl ServiceDriver for MissingProbeDriver {
    fn request(&mut self, _: &mut ServiceContext, _: &mut JobPool, _: AppRequest) {}
    fn poll(&mut self, c: &mut ServiceContext, _: &mut JobPool, _: RoundBudget) {
        let Some(node) = self.node else {
            c.graph
                .edit(GraphEdit::AddNode {
                    kind: NodeKind::MediaPlaylist,
                    channels: 2,
                })
                .expect("the media node is accepted");
            let node = c
                .graph
                .snapshot_ref()
                .nodes
                .iter()
                .find(|state| state.media.is_some())
                .expect("the media node published")
                .id;
            c.graph
                .edit(GraphEdit::EditMedia {
                    node,
                    edit: MediaEdit::AddTracks {
                        playlist: 0,
                        tracks: vec![Track {
                            path: std::path::PathBuf::from("C:/music/probe.mp3"),
                            title: "probe".into(),
                            duration_secs: None,
                        }],
                        at: None,
                    },
                })
                .expect("the track edit is accepted");
            // A line must exist before the card can project a missing set; the
            // snapshot at the end of this round publishes it.
            c.media_playback.sync_graph(c.graph.snapshot_ref());
            self.node = Some(node);
            return;
        };
        if self.fed {
            return;
        }
        self.fed = true;
        c.media_playback.mark_missing(node, 0);
    }
    fn begin_exit(&mut self, _: &mut ServiceContext, _: &mut JobPool) {
        self.exiting = true;
    }
    fn is_drained(&self) -> bool {
        // Undrained keeps the loop cycling on its 10 ms cadence without
        // demand, so the feeding round runs with nothing pending; exit must
        // still be able to retire the service.
        self.exiting
    }
}

/// Regression: the missing-file set is card-only state (`runtime()` has no
/// missing field), so without the playback-line token the publish gate sees an
/// unchanged round and the row warning would stay stale until an unrelated
/// event forced a publication.
#[test]
fn the_service_loop_publishes_a_missing_observation_while_otherwise_idle() {
    let runtime = ServiceRuntime::spawn_with_driver(MissingProbeDriver {
        node: None,
        fed: false,
        exiting: false,
    })
    .unwrap();
    let handle = runtime.handle();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        assert!(
            std::time::Instant::now() < deadline,
            "the missing observation never reached the published snapshot"
        );
        let published = handle.try_snapshot().is_some_and(|snapshot| {
            snapshot
                .graph
                .media
                .first()
                .is_some_and(|card| card.missing == vec![0])
        });
        if published {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    crate::test_harness::finish_service(runtime);
}

/// Every tokened domain must move the revision exactly when its content
/// can change the published snapshot; idempotent re-projections must not
/// churn it (the hot per-round paths depend on that).
#[test]
fn snapshot_revision_tracks_every_tokened_domain() {
    let mut c = ServiceContext::default();
    let initial = snapshot_revision(&c);
    // A projection that changes nothing (wrong generation) is inert.
    c.core.managed_execution(SessionGeneration(7), true, None);
    assert_eq!(
        snapshot_revision(&c),
        initial,
        "an inert projection must not churn any token"
    );

    // Graph domain: an accepted edit advances the candidate revision.
    let before = snapshot_revision(&c);
    let source = primary_node_of(
        &c.graph.snapshot_ref().graph,
        moiren_core::graph::NodeKind::Source,
    )
    .expect("default source")
    .id();
    c.graph
        .edit(GraphEdit::SetLabel {
            node: source,
            label: "Mic".into(),
        })
        .expect("label edit validates");
    assert_ne!(snapshot_revision(&c), before, "graph edit must bump");

    // Core domain: desired intent and execution projection.
    let before = snapshot_revision(&c);
    c.core
        .managed_desired(probe_session())
        .expect("spec validates");
    assert_ne!(snapshot_revision(&c), before, "desired change must bump");
    let generation = c.core.generation();
    c.core.managed_execution(generation, false, None);
    let starting = snapshot_revision(&c);
    // The driver re-projects the same execution facts every round.
    c.core.managed_execution(generation, false, None);
    assert_eq!(
        snapshot_revision(&c),
        starting,
        "steady re-projection must not churn the core token"
    );
    c.core.managed_execution(generation, true, None);
    assert_ne!(
        snapshot_revision(&c),
        starting,
        "running transition must bump"
    );

    // Exports domain: availability drives every projected resource state.
    let before = snapshot_revision(&c);
    c.exports.set_available(true);
    assert_ne!(snapshot_revision(&c), before, "availability flip must bump");
    let available = snapshot_revision(&c);
    c.exports.set_available(true);
    assert_eq!(
        snapshot_revision(&c),
        available,
        "idempotent availability must not churn"
    );
    c.exports
        .set_authorizations(&[ExportAuthorization {
            endpoint_id: moiren_engine::node::VirtualEndpointId::from_bytes([0x11; 16]),
            allow_default: true,
        }])
        .expect("authorization validates");
    assert_ne!(
        snapshot_revision(&c),
        available,
        "authorization change must bump"
    );

    // Catalog domain: content-equal refresh keeps the token, a real
    // refresh moves it.
    let before = snapshot_revision(&c);
    c.replace_catalog(DeviceCatalog::default());
    assert_eq!(
        snapshot_revision(&c),
        before,
        "content-equal catalog refresh must not churn"
    );
    let catalog = DeviceCatalog {
        default_output_endpoint_id: Some("probe-output".into()),
        ..DeviceCatalog::default()
    };
    c.replace_catalog(catalog);
    assert_ne!(
        snapshot_revision(&c),
        before,
        "catalog content change must bump"
    );
}

/// A missing-file observation changes only the media cards: the runtime
/// reading has no missing field, so the playback-line token is the only thing
/// that can make the publish gate see the warning. Locks the token movement
/// and proves the card projection carries the set.
#[test]
fn a_missing_observation_bumps_the_revision_and_rides_the_media_cards() {
    let mut c = ServiceContext::default();
    c.graph
        .edit(GraphEdit::AddNode {
            kind: NodeKind::MediaPlaylist,
            channels: 2,
        })
        .expect("the media node is accepted");
    let node = c
        .graph
        .snapshot_ref()
        .nodes
        .iter()
        .find(|state| state.media.is_some())
        .expect("the media node published")
        .id;
    c.graph
        .edit(GraphEdit::EditMedia {
            node,
            edit: MediaEdit::AddTracks {
                playlist: 0,
                tracks: vec![Track {
                    path: std::path::PathBuf::from("C:/music/probe.mp3"),
                    title: "probe".into(),
                    duration_secs: None,
                }],
                at: None,
            },
        })
        .expect("the track edit is accepted");
    c.media_playback.sync_graph(c.graph.snapshot_ref());

    let published = snapshot(&c);
    assert!(
        published.graph.media[0].missing.is_empty(),
        "nothing is missing yet"
    );
    let before = snapshot_revision(&c);

    c.media_playback.mark_missing(node, 0);
    assert_ne!(
        snapshot_revision(&c),
        before,
        "a newly missing track must bump the revision"
    );
    // The cheap directly compared inputs still match, so only the token can
    // trigger the publication: `runtime()` has no missing field to compare.
    assert!(
        small_snapshot_inputs_match(&c, &published),
        "the missing set is invisible to the directly compared inputs"
    );
    let republished = snapshot(&c);
    assert_eq!(republished.graph.media[0].missing, vec![0]);

    // Re-observing the same set is the row probe's steady path: it must not
    // churn the token.
    let marked = snapshot_revision(&c);
    c.media_playback.mark_missing(node, 0);
    assert_eq!(
        snapshot_revision(&c),
        marked,
        "re-marking a missing track must not churn"
    );

    // A readable-again observation must publish the warning removal too.
    c.media_playback.unmark_missing(node, 0);
    assert_ne!(
        snapshot_revision(&c),
        marked,
        "clearing the warning must bump the revision"
    );
    assert!(
        snapshot(&c).graph.media[0].missing.is_empty(),
        "the warning left the published card"
    );
}

/// The directly compared snapshot inputs must decide exactly like a full
/// rebuild followed by the publish dedup: `small_snapshot_inputs_match`
/// against the published snapshot must agree with `snapshot(&c) ==
/// published`, including the freshness filters applied at publication.
#[test]
fn small_snapshot_inputs_match_tracks_directly_compared_fields() {
    let mut c = ServiceContext::default();
    let published = snapshot(&c);
    let oracle = |c: &ServiceContext, published: &AppSnapshot| {
        small_snapshot_inputs_match(c, published) == (snapshot(c) == *published)
    };
    assert!(oracle(&c, &published), "unchanged context: both agree");

    c.latency_profile = AudioLatencyProfile::Low;
    assert!(!small_snapshot_inputs_match(&c, &published));
    assert!(oracle(&c, &published), "latency profile: both agree");
    let published = snapshot(&c);

    c.control.pending_gain_pan = Some((0.5, 0.0));
    assert!(!small_snapshot_inputs_match(&c, &published));
    assert!(oracle(&c, &published), "control: both agree");
    let published = snapshot(&c);

    c.audio_settings.processing.block_frames = 128;
    assert!(!small_snapshot_inputs_match(&c, &published));
    assert!(oracle(&c, &published), "audio settings: both agree");
    let published = snapshot(&c);

    c.catalog_error = Some("probe failure".into());
    assert!(!small_snapshot_inputs_match(&c, &published));
    assert!(oracle(&c, &published), "catalog error: both agree");
    let published = snapshot(&c);

    c.set_plugin_scan_config(PluginScanConfig {
        use_default_folders: false,
        ..Default::default()
    });
    assert!(!small_snapshot_inputs_match(&c, &published));
    assert!(oracle(&c, &published), "plugin scan scope: both agree");
    let published = snapshot(&c);

    c.plugin_scan.phase = PluginScanPhase::Scanning;
    c.plugin_scan.progress = Some(PluginScanProgress {
        total_files: 1,
        ..Default::default()
    });
    assert!(!small_snapshot_inputs_match(&c, &published));
    assert!(oracle(&c, &published), "plugin scan progress: both agree");
    let published = snapshot(&c);

    c.tone_session = true;
    assert!(!small_snapshot_inputs_match(&c, &published));
    assert!(oracle(&c, &published), "tone session: both agree");

    // The active-settings publication applies the same freshness filter
    // as `snapshot`, so both views must agree through the lifecycle.
    c.core
        .managed_desired(probe_session())
        .expect("spec validates");
    let generation = c.core.generation();
    c.core.managed_execution(generation, true, None);
    assert!(oracle(&c, &published), "running, no active settings: agree");
    c.active_audio_settings = Some(c.audio_settings.clone());
    assert!(!small_snapshot_inputs_match(&c, &published));
    assert!(oracle(&c, &published), "fresh active settings: agree");
    let published = snapshot(&c);
    assert!(small_snapshot_inputs_match(&c, &published));
    // Advancing the intent generation retires the active-settings slot:
    // the published snapshot filters it as stale.
    c.core.start(probe_session()).expect("spec validates");
    assert!(
        oracle(&c, &published),
        "stale active settings filtered: agree"
    );
}
