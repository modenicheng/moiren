//! Driver-side console-analysis tests: the highlighted track gains an
//! analysis through the single-slot lane, an unanalyzable file settles into
//! a cached empty result, and a cached track never re-queues a job. The rig
//! mirrors `managed::imports_tests` (FakeBackend factory, manual tick loop);
//! the media fixture reuses the engine repo's real WAV file, read-only.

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
                "media analysis never settled: in-flight {:?}, cached {:?}",
                self.driver.media_analysis,
                self.c.media_analysis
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

    fn add_track(&mut self, node: NodeId, path: PathBuf) {
        self.request(AppRequest::EditGraph(GraphEdit::EditMedia {
            node,
            edit: MediaEdit::AddTracks {
                playlist: 0,
                tracks: vec![Track {
                    path,
                    title: "tone".into(),
                    duration_secs: Some(2),
                }],
                at: None,
            },
        }));
    }

    /// Point the console highlight at `index` the way a stopped line does.
    fn select(&mut self, node: NodeId, index: usize) {
        self.request(AppRequest::MediaTransport {
            node,
            action: MediaAction::Select(index),
        });
    }
}

/// The engine repo's real WAV fixture, used read-only (untagged, no cover).
fn wav_fixture() -> PathBuf {
    Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../audio/moiren-media/tests/fixtures/media/tone-440-8k-2s.wav"
    ))
    .to_path_buf()
}

#[test]
fn a_console_track_gains_an_analysis_with_full_peaks_and_no_cover() {
    let mut rig = Rig::new();
    let wav = wav_fixture();
    let node = rig.add_media_node();
    rig.add_track(node, wav.clone());
    rig.select(node, 0);

    rig.wait(|rig| rig.c.media_analysis.get(&wav).is_some());
    let published = snapshot(&rig.c);
    let card = published
        .graph
        .media
        .iter()
        .find(|card| card.node == node)
        .expect("the media node has a card");
    let analysis = card
        .analysis
        .as_ref()
        .expect("the console track is analyzed");
    assert_eq!(analysis.peaks.len(), WAVE_COLUMNS);
    assert_eq!(analysis.peaks.iter().copied().max(), Some(255));
    assert_eq!(analysis.artist, None, "the fixture carries no tags");
    assert_eq!(analysis.cover, None, "the fixture carries no cover art");
}

#[test]
fn an_unanalyzable_track_caches_an_empty_result_and_stops_retrying() {
    let mut rig = Rig::new();
    let ghost = std::env::temp_dir().join("moiren-analysis-ghost-does-not-exist.wav");
    let node = rig.add_media_node();
    rig.add_track(node, ghost.clone());
    rig.select(node, 0);

    rig.wait(|rig| rig.c.media_analysis.get(&ghost).is_some());
    let entry = rig
        .c
        .media_analysis
        .get(&ghost)
        .expect("the entry is cached");
    assert!(entry.peaks.is_empty());
    assert_eq!(entry.artist, None);
    assert_eq!(entry.cover, None);
    // The empty result settles the work: pumping the loop must not submit
    // another job for the same dead path.
    for _ in 0..20 {
        rig.tick();
    }
    assert!(rig.driver.media_analysis.is_none());
}

/// A copy of the repo's real WAV fixture under a unique temp directory;
/// removed on drop, which also runs when an assertion fails and unwinds.
/// A real second file keeps the missing-file probe (and with it the
/// `Select`-a-missing-track failure path) out of the test's business.
struct TempFixture(PathBuf);

impl TempFixture {
    fn new(name: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|since| since.as_nanos() as u64)
            .unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("moiren-analysis-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&dir).expect("create temp dir");
        let source = Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../audio/moiren-media/tests/fixtures/media/tone-440-8k-2s.wav"
        ));
        let target = dir.join(name);
        fs::copy(source, &target).expect("copy the wav fixture");
        Self(target)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempFixture {
    fn drop(&mut self) {
        if let Some(parent) = self.0.parent() {
            let _ = fs::remove_dir_all(parent);
        }
    }
}

#[test]
fn a_cached_track_becomes_current_again_without_a_new_job() {
    let mut rig = Rig::new();
    let wav = wav_fixture();
    let switched = TempFixture::new("switch-real.wav");
    let node = rig.add_media_node();
    rig.add_track(node, wav.clone());
    rig.add_track(node, switched.path().to_path_buf());
    rig.select(node, 0);
    rig.wait(|rig| rig.c.media_analysis.get(&wav).is_some());

    rig.select(node, 1);
    rig.wait(|rig| rig.c.media_analysis.get(switched.path()).is_some());
    // Back to the first track: a cache hit must not submit anything, on
    // this or any later tick.
    rig.select(node, 0);
    let epoch = rig.c.media_analysis.epoch();
    for _ in 0..20 {
        rig.tick();
    }
    assert!(rig.driver.media_analysis.is_none());
    assert_eq!(rig.c.media_analysis.epoch(), epoch);
}
