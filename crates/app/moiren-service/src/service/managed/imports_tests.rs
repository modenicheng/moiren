//! Driver-side media import tests: queue → progress → completion → one
//! reversible edit, the newest-request-wins token guard, and the core
//! driver's degraded transport. The scan fixtures reuse the engine repo's
//! real media files; the rig mirrors `managed::tests::Rig` (FakeBackend
//! factory, manual tick loop) because structural test edits auto-apply and
//! need a working backend.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use moiren_core::graph::NodeKind;

use crate::service::test_backend::FakeBackend;

use super::*;

struct Rig {
    driver: ManagedDriver,
    c: ServiceContext,
    pool: JobPool,
}

impl Rig {
    fn new() -> Self {
        let backend = FakeBackend::default();
        Self {
            driver: ManagedDriver::new(move |_| Ok(Box::new(backend.clone()))),
            c: ServiceContext::default(),
            pool: JobPool::new().expect("fixed job pool"),
        }
    }

    fn request(&mut self, request: AppRequest) {
        self.driver.request(&mut self.c, &mut self.pool, request);
    }

    fn tick(&mut self) {
        self.driver
            .poll(&mut self.c, &mut self.pool, RoundBudget::default());
        self.c.dispatch(&mut self.pool);
        std::thread::sleep(Duration::from_millis(2));
    }

    fn wait(&mut self, predicate: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !predicate(self) {
            assert!(
                Instant::now() < deadline,
                "media import never settled: summary {:?}, in-flight {:?}",
                self.c.media_import_summary,
                self.c.media_imports,
            );
            self.tick();
        }
    }

    /// Add a Media Playlist node (structural edit, like the UI would) and
    /// return its id.
    fn add_media_node(&mut self) -> NodeId {
        self.request(AppRequest::EditGraph(GraphEdit::AddNode {
            kind: NodeKind::MediaPlaylist,
            channels: 2,
        }));
        self.c
            .graph
            .snapshot_ref()
            .nodes
            .iter()
            .find(|state| state.media.is_some())
            .expect("the new media node carries playlist state")
            .id
    }

    fn active_track_count(&self, node: NodeId) -> usize {
        self.c
            .graph
            .snapshot_ref()
            .node(node)
            .and_then(|state| state.media.as_ref())
            .and_then(|media| media.active())
            .map_or(0, |list| list.tracks.len())
    }
}

/// Temp root under the system temp dir with a unique suffix; removed on
/// drop, which also runs when an assertion fails and unwinds.
struct TempRoot(PathBuf);

impl TempRoot {
    fn new(tag: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|since| since.as_nanos() as u64)
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "moiren-import-{}-{}-{nanos}",
            tag,
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp root");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Copy the repo's real WAV fixture under `name` so each test works on its
/// own file identity.
fn fixture_copy(root: &TempRoot, name: &str) -> PathBuf {
    let source = Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../audio/moiren-media/tests/fixtures/media/tone-440-8k-2s.wav"
    ));
    let target = root.path().join(name);
    fs::copy(source, &target).expect("copy the wav fixture");
    target
}

#[test]
fn a_queued_import_tracks_progress_and_lands_the_scanned_files_as_one_edit() {
    let mut rig = Rig::new();
    let root = TempRoot::new("import-lands");
    let wav = fixture_copy(&root, "tone-440-8k-2s.wav");
    let node = rig.add_media_node();

    rig.request(AppRequest::ImportMedia {
        node,
        paths: vec![wav.clone()],
    });
    // Queueing publishes exactly one in-flight entry for the node's active
    // list before any poll ran.
    assert_eq!(rig.c.media_import_summary, None);
    assert_eq!(rig.c.media_imports.len(), 1);
    assert_eq!(rig.c.media_imports[0].node, node);
    assert_eq!(rig.c.media_imports[0].playlist, 0);

    rig.wait(|rig| rig.c.media_import_summary.is_some());
    // Completion removes the in-flight entry.
    assert!(rig.c.media_imports.is_empty());
    let summary = rig.c.media_import_summary.clone().expect("summary set");
    assert_eq!(summary.node, node);
    assert_eq!(summary.added, 1);
    assert_eq!(summary.duplicates, 0);
    assert_eq!(summary.overflow, 0);
    assert_eq!(summary.skipped_unsupported, 0);
    assert_eq!(summary.skipped_unreadable, 0);
    assert_eq!(summary.cause, None);
    // The track really is in the graph's active list now, probed with its
    // whole-second duration.
    let snapshot = rig.c.graph.snapshot_ref();
    let media = snapshot
        .node(node)
        .and_then(|state| state.media.as_ref())
        .expect("media state");
    assert_eq!(media.playlists[0].tracks.len(), 1);
    let track = &media.playlists[0].tracks[0];
    assert_eq!(track.title, "tone-440-8k-2s");
    assert_eq!(track.duration_secs, Some(2));
    assert!(track.path.is_absolute());
}

#[test]
fn reimporting_the_same_files_counts_duplicates_and_adds_nothing() {
    let mut rig = Rig::new();
    let root = TempRoot::new("import-duplicate");
    let wav = fixture_copy(&root, "duplicate.wav");
    let node = rig.add_media_node();

    rig.request(AppRequest::ImportMedia {
        node,
        paths: vec![wav],
    });
    rig.wait(|rig| {
        rig.c
            .media_import_summary
            .as_ref()
            .is_some_and(|summary| summary.added == 1)
    });

    rig.request(AppRequest::ImportMedia {
        node,
        paths: vec![root.path().join("duplicate.wav")],
    });
    rig.wait(|rig| {
        rig.c
            .media_import_summary
            .as_ref()
            .is_some_and(|summary| summary.added == 0)
    });
    let summary = rig.c.media_import_summary.clone().expect("summary set");
    assert_eq!(summary.added, 0);
    assert_eq!(summary.duplicates, 1);
    assert_eq!(summary.overflow, 0);
    assert_eq!(summary.cause, None);
    assert_eq!(rig.active_track_count(node), 1);
}

#[test]
fn a_non_media_node_or_an_empty_selection_is_a_silent_no_op() {
    let mut rig = Rig::new();
    // The fixed default chain ships a Gain node: not a media node.
    let gain = rig
        .c
        .graph
        .snapshot_ref()
        .graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Gain)
        .expect("fixed chain gain")
        .id();
    rig.request(AppRequest::ImportMedia {
        node: gain,
        paths: vec![PathBuf::from("C:\\music\\whatever.mp3")],
    });
    assert!(rig.c.media_imports.is_empty());
    assert_eq!(rig.c.media_import_summary, None);

    let node = rig.add_media_node();
    rig.request(AppRequest::ImportMedia {
        node,
        paths: Vec::new(),
    });
    assert!(rig.c.media_imports.is_empty());
    assert_eq!(rig.c.media_import_summary, None);
    assert_eq!(rig.active_track_count(node), 0);
}

#[test]
fn a_completion_from_a_superseded_import_is_dropped_wholesale() {
    let mut rig = Rig::new();
    let root = TempRoot::new("import-token");
    let wav = fixture_copy(&root, "current.wav");
    let stale = fixture_copy(&root, "stale.wav");
    let node = rig.add_media_node();

    rig.request(AppRequest::ImportMedia {
        node,
        paths: vec![wav],
    });
    let stale_token = rig
        .driver
        .media_imports
        .active
        .as_ref()
        .expect("queueing tracked the in-flight import")
        .token;
    // A newer request has won: the active token moved on while the stale
    // job's completion is still travelling.
    rig.driver.media_imports.active.as_mut().unwrap().token = stale_token + 1;
    let stale_outcome = ScanOutcome {
        tracks: vec![Track {
            path: stale,
            title: "stale".into(),
            duration_secs: Some(2),
        }],
        skipped_unsupported: 7,
        skipped_unreadable: 3,
    };
    rig.driver
        .complete_media_import(&mut rig.c, stale_token, node, 0, stale_outcome);
    // The stale result owns nothing: no summary, no edit, progress intact.
    assert_eq!(rig.c.media_import_summary, None);
    assert_eq!(rig.c.media_imports.len(), 1);
    assert_eq!(rig.active_track_count(node), 0);
    assert!(rig.c.graph.snapshot_ref().last_error.is_none());

    // Restoring the token lets the genuine completion through.
    rig.driver.media_imports.active.as_mut().unwrap().token = stale_token;
    rig.wait(|rig| rig.c.media_import_summary.is_some());
    let summary = rig.c.media_import_summary.clone().expect("summary set");
    assert_eq!(summary.added, 1);
    assert_eq!(summary.skipped_unsupported, 0);
    assert_eq!(summary.skipped_unreadable, 0);
    assert!(rig.c.media_imports.is_empty());
}

#[test]
fn completing_an_import_whose_node_was_removed_reports_nothing_added() {
    let mut rig = Rig::new();
    let root = TempRoot::new("import-node-gone");
    let wav = fixture_copy(&root, "gone.wav");
    let node = rig.add_media_node();
    rig.request(AppRequest::ImportMedia {
        node,
        paths: vec![wav],
    });
    // The user deletes the node while the scan is in flight.
    rig.request(AppRequest::EditGraph(GraphEdit::RemoveNode(node)));

    rig.wait(|rig| rig.c.media_import_summary.is_some());
    assert!(rig.c.media_imports.is_empty());
    let summary = rig.c.media_import_summary.clone().expect("summary set");
    assert_eq!(summary.node, node);
    assert_eq!(summary.added, 0);
    assert_eq!(summary.duplicates, 0);
    assert_eq!(summary.cause, None);
    // No crash, no fabricated graph error: the graph simply moved on.
    assert!(rig.c.graph.snapshot_ref().last_error.is_none());
}

#[test]
fn the_core_driver_degrades_a_transport_action_into_a_failed_line() {
    // `ServiceRuntime::spawn` runs the core driver: no native backend, no
    // engine session, no worker lanes.
    let runtime = ServiceRuntime::spawn().unwrap();
    let handle = runtime.handle();
    handle
        .try_request(AppRequest::EditGraph(GraphEdit::AddNode {
            kind: NodeKind::MediaPlaylist,
            channels: 2,
        }))
        .expect("the request queue accepts ordinary requests");
    let deadline = Instant::now() + Duration::from_secs(5);
    let node = loop {
        assert!(Instant::now() < deadline, "the media node never published");
        if let Some(snapshot) = handle.try_snapshot()
            && let Some(state) = snapshot.graph.nodes.iter().find(|s| s.media.is_some())
        {
            break state.id;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    // One track in the list: an empty list would silence Play instead of
    // failing it, so the degraded path needs a playable-looking target.
    handle
        .try_request(AppRequest::EditGraph(GraphEdit::EditMedia {
            node,
            edit: MediaEdit::AddTracks {
                playlist: 0,
                tracks: vec![Track {
                    path: PathBuf::from("C:\\music\\probe.wav"),
                    title: "probe".into(),
                    duration_secs: Some(2),
                }],
                at: None,
            },
        }))
        .expect("the request queue accepts ordinary requests");
    handle
        .try_request(AppRequest::MediaTransport {
            node,
            action: MediaAction::Play,
        })
        .expect("the request queue accepts ordinary requests");

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(
            Instant::now() < deadline,
            "the degraded play never published"
        );
        let snapshot = handle.try_snapshot().expect("snapshot published");
        let card = snapshot.graph.media.iter().find(|card| card.node == node);
        let reading = snapshot.media.iter().find(|reading| reading.node == node);
        if let (Some(card), Some(reading)) = (card, reading)
            && card.phase == MediaPhase::Failed
        {
            // Without a native backend there is no engine, so Play fails
            // with the audio cause instead of pretending to start.
            assert_eq!(reading.phase, MediaPhase::Failed);
            assert_eq!(reading.error, Some(fault_causes::MEDIA_AUDIO_NOT_RUNNING));
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    crate::test_harness::finish_service(runtime);
}

#[test]
fn imports_queue_behind_a_busy_lane_and_land_in_arrival_order() {
    let mut rig = Rig::new();
    let root = TempRoot::new("import-queue");
    let first = fixture_copy(&root, "batch-one.wav");
    let second = fixture_copy(&root, "batch-two.wav");
    let node = rig.add_media_node();

    // Occupy the single-slot scan lane with a job that returns only once
    // the test releases it, so both imports have to queue.
    let (release, gate) = std::sync::mpsc::channel::<()>();
    rig.pool
        .try_submit(
            JobPriority::PluginScan,
            Box::new(move || {
                let _ = gate.recv();
            }),
        )
        .expect("the idle lane admits the blocker job");

    rig.request(AppRequest::ImportMedia {
        node,
        paths: vec![first],
    });
    rig.request(AppRequest::ImportMedia {
        node,
        paths: vec![second],
    });
    // Busy is not a refusal: no summary, both requests visible in the
    // snapshot (queued, scanned: 0), and nothing in flight yet.
    assert_eq!(rig.c.media_import_summary, None);
    assert_eq!(rig.c.media_imports.len(), 2);
    assert!(rig.c.media_imports.iter().all(|entry| entry.scanned == 0));
    assert!(rig.driver.media_imports.active.is_none());
    assert_eq!(rig.driver.media_imports.pending.len(), 2);

    drop(release);
    rig.wait(|rig| {
        rig.driver.media_imports.active.is_none() && rig.driver.media_imports.pending.is_empty()
    });
    // Both batches landed in arrival order, and the one-shot summary is the
    // last completion — the second import's result.
    let titles: Vec<&str> = rig
        .c
        .graph
        .snapshot_ref()
        .node(node)
        .and_then(|state| state.media.as_ref())
        .and_then(|media| media.active())
        .map(|list| {
            list.tracks
                .iter()
                .map(|track| track.title.as_str())
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(titles, vec!["batch-one", "batch-two"]);
    let summary = rig.c.media_import_summary.clone().expect("summary set");
    assert_eq!(summary.node, node);
    assert_eq!(summary.added, 1);
    assert_eq!(summary.duplicates, 0);
    assert_eq!(summary.cause, None);
}

#[test]
fn the_pending_queue_refuses_only_the_request_over_the_cap() {
    let mut rig = Rig::new();
    let root = TempRoot::new("import-cap");
    let node = rig.add_media_node();
    let (release, gate) = std::sync::mpsc::channel::<()>();
    rig.pool
        .try_submit(
            JobPriority::PluginScan,
            Box::new(move || {
                let _ = gate.recv();
            }),
        )
        .expect("the idle lane admits the blocker job");

    for index in 0..MAX_PENDING_MEDIA_IMPORTS {
        rig.request(AppRequest::ImportMedia {
            node,
            paths: vec![root.path().join(format!("filler-{index}.wav"))],
        });
    }
    assert_eq!(rig.c.media_import_summary, None);
    assert_eq!(
        rig.driver.media_imports.pending.len(),
        MAX_PENDING_MEDIA_IMPORTS
    );
    assert_eq!(rig.c.media_imports.len(), MAX_PENDING_MEDIA_IMPORTS);

    // The next request would overflow the queue: refused with the
    // unavailable cause, without displacing anything already queued.
    rig.request(AppRequest::ImportMedia {
        node,
        paths: vec![root.path().join("over-the-cap.wav")],
    });
    let summary = rig
        .c
        .media_import_summary
        .clone()
        .expect("the request over the cap is refused");
    assert_eq!(summary.node, node);
    assert_eq!(summary.cause, Some(fault_causes::MEDIA_IMPORT_UNAVAILABLE));
    assert_eq!(summary.added, 0);
    assert_eq!(
        rig.driver.media_imports.pending.len(),
        MAX_PENDING_MEDIA_IMPORTS
    );
    assert_eq!(rig.c.media_imports.len(), MAX_PENDING_MEDIA_IMPORTS);
    drop(release);
}
