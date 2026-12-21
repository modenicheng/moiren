//! Driver-side playback tests: a transport request spawns a
//! `PlaybackSession` on the running owner's media endpoint, the poll phase
//! folds the worker's statuses back into the media lines and the persisted
//! cursor, and removing the node retires the session on the cleanup lane.
//! The rig mirrors `managed::tests::Rig` (FakeBackend factory, manual tick
//! loop). The fake owner is switched to its realtime block mode: without it
//! it renders only 8 frames per wakeup (~15 ms apart on Windows), the media
//! ring fills and a 2-second fixture would crawl for minutes. With 256-frame
//! realtime blocks playback advances at 1x, so every deadline below only has
//! to absorb scheduling jitter on a loaded machine.

use std::{
    fs,
    path::PathBuf,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

use moiren_core::graph::NodeKind;
use moiren_engine::host::ManagedMediaFeed;
use moiren_engine::media::MediaSettings;

use crate::service::test_backend::FakeBackend;

use super::*;

const WAV_FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../audio/moiren-media/tests/fixtures/media/tone-440-8k-2s.wav"
);
const FLAC_FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../audio/moiren-media/tests/fixtures/media/tone-440-8k-2s.flac"
);

struct Rig {
    driver: ManagedDriver,
    c: ServiceContext,
    pool: JobPool,
}

impl Rig {
    fn new() -> Self {
        let backend = FakeBackend::default();
        // Realtime block mode before the backend moves into the factory: the
        // owner renders `timed_meter_frames` and sleeps the matching wall
        // time, which drains the media ring at 1x. Must stay within the
        // session's `max_block_frames` (256 below).
        backend.0.timed_meter_frames.store(256, Ordering::Relaxed);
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
        self.wait_up_to(20, "condition", predicate);
    }

    /// Same discipline with a larger budget for passes that outlast several
    /// real seconds of fixture playback.
    fn wait_up_to(&mut self, seconds: u64, what: &str, predicate: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(seconds);
        while !predicate(self) {
            assert!(
                Instant::now() < deadline,
                "playback never reached {what}: reading {:?}, card {:?}",
                self.lines_runtime(),
                self.cards(),
            );
            self.tick();
        }
    }

    /// Start the fixed tone session the way the managed rig does, so the
    /// service owns a running audio session.
    fn start(&mut self) {
        self.request(AppRequest::Start(SessionSpec {
            source: InputSelection::Tone {
                frequency_hz: 440.0,
            },
            output_endpoint_id: "output".into(),
            gain: 1.0,
            pan: 0.0,
            max_block_frames: 256,
        }));
        self.wait(|r| r.c.core.phase() == SessionPhase::Running);
    }

    /// The running owner's media endpoint handle for `node`, once the active
    /// plan has prepared it. The playback tests use it to stage claim states
    /// that a dead worker would leave behind.
    fn media_handle(&mut self, node: NodeId) -> ManagedMediaFeed {
        self.wait(|r| {
            r.driver
                .owner
                .as_ref()
                .is_some_and(|owner| owner.observer.media_feed(node).is_ok())
        });
        self.driver
            .owner
            .as_ref()
            .expect("the rig owns a running engine")
            .observer
            .media_feed(node)
            .expect("the media endpoint is prepared")
    }

    /// Add a media playlist node wired to the default output sink: the
    /// session only advances while an RT consumer drains its ring, and the
    /// ring is shrunk to the minimum so the engine's bounded drain waits on
    /// track switches finish well inside their deadline. Returns the
    /// node id.
    fn add_media_chain(&mut self) -> NodeId {
        self.request(AppRequest::EditGraph(GraphEdit::AddNode {
            kind: NodeKind::MediaPlaylist,
            channels: 2,
        }));
        let node = self
            .c
            .graph
            .snapshot_ref()
            .nodes
            .iter()
            .find(|state| state.media.is_some())
            .expect("the new media node carries playlist state")
            .id;
        self.request(AppRequest::EditGraph(GraphEdit::SetBuiltin {
            node,
            state: BuiltinState::MediaPlaylist(MediaSettings {
                buffer_frames: 1024,
            }),
        }));
        let media_out = self
            .c
            .graph
            .snapshot_ref()
            .graph
            .get_node(node)
            .expect("media node")
            .outputs()[0]
            .id();
        let sink = self
            .c
            .graph
            .snapshot_ref()
            .graph
            .nodes()
            .iter()
            .find(|entry| entry.kind() == NodeKind::Sink)
            .expect("fixed chain sink")
            .id();
        let sink_in = self
            .c
            .graph
            .snapshot_ref()
            .graph
            .get_node(sink)
            .expect("sink node")
            .inputs()[0]
            .id();
        // The sink input already feeds from the fixed chain: one atomic
        // edit displaces that edge instead of failing the connect.
        self.request(AppRequest::EditGraph(GraphEdit::ConnectReplacing {
            source: media_out,
            destination: sink_in,
        }));
        self.wait(|r| {
            let snapshot = r.c.graph.snapshot_ref();
            snapshot.preparing_nodes.is_empty() && snapshot.active_revision.is_some()
        });
        node
    }

    fn set_tracks(&mut self, node: NodeId, paths: &[&str]) {
        self.request(AppRequest::EditGraph(GraphEdit::EditMedia {
            node,
            edit: MediaEdit::AddTracks {
                playlist: 0,
                tracks: paths
                    .iter()
                    .map(|path| Track {
                        path: PathBuf::from(path),
                        title: "probe".into(),
                        duration_secs: Some(2),
                    })
                    .collect(),
                at: None,
            },
        }));
    }

    fn transport(&mut self, node: NodeId, action: MediaAction) {
        self.request(AppRequest::MediaTransport { node, action });
    }

    fn play(&mut self, node: NodeId) {
        self.transport(node, MediaAction::Play);
    }

    fn lines_runtime(&self) -> Vec<MediaSnapshot> {
        self.c.media_playback.runtime()
    }

    fn cards(&self) -> Vec<MediaCard> {
        self.c.media_playback.cards(self.c.graph.snapshot_ref())
    }

    fn reading(&self, node: NodeId) -> MediaSnapshot {
        self.lines_runtime()
            .into_iter()
            .find(|reading| reading.node == node)
            .expect("the media node has a playback line")
    }

    fn card(&self, node: NodeId) -> MediaCard {
        self.cards()
            .into_iter()
            .find(|card| card.node == node)
            .expect("the media node has a card")
    }

    /// The persisted media state of the node (the checkpointed cursor).
    fn media_state(&self, node: NodeId) -> crate::service::MediaState {
        self.c
            .graph
            .snapshot_ref()
            .node(node)
            .and_then(|state| state.media.clone())
            .expect("media state")
    }
}

impl Drop for Rig {
    /// Same teardown as `managed::tests::Rig`: without a full exit every
    /// dropped rig leaks a fake audio owner thread that keeps rendering at
    /// full speed, and the sibling tests' realtime drains starve on CPU.
    fn drop(&mut self) {
        self.c.core.begin_exit();
        self.driver.begin_exit(&mut self.c, &mut self.pool);
        self.wait_up_to(60, "exit drain", |r| {
            r.driver.is_drained() && r.pool.is_idle() && r.c.pending_jobs() == 0
        });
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
            "moiren-playback-{}-{}-{nanos}",
            tag,
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp root");
        Self(dir)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn play_runs_the_track_and_reports_progress_through_the_snapshots() {
    let mut rig = Rig::new();
    rig.start();
    let node = rig.add_media_chain();
    rig.set_tracks(node, &[WAV_FIXTURE]);
    rig.play(node);

    // The published surfaces carry the playing story: the app snapshot's
    // runtime reading and the graph snapshot's card agree.
    rig.wait_up_to(30, "Playing", |r| {
        let snapshot = crate::service::snapshot(&r.c);
        let reading = snapshot
            .media
            .iter()
            .find(|reading| reading.node == node)
            .expect("media reading published");
        let card = snapshot
            .graph
            .media
            .iter()
            .find(|card| card.node == node)
            .expect("media card published");
        reading.phase == MediaPhase::Playing
            && reading.current == Some(0)
            && card.phase == MediaPhase::Playing
            && card.current == Some(0)
    });
    assert!(rig.driver.playback_sessions.contains_key(&node));

    // The position rides the app snapshot and moves with playback.
    let first = rig.reading(node).position_ms;
    rig.wait_up_to(30, "advancing position", |r| {
        r.reading(node).position_ms > first
    });
}

#[test]
fn pause_freezes_the_reported_position_and_play_resumes_from_it() {
    let mut rig = Rig::new();
    rig.start();
    let node = rig.add_media_chain();
    rig.set_tracks(node, &[WAV_FIXTURE]);
    rig.play(node);
    // Pause just after the first quantum: the position is then guaranteed
    // more than 250 ms of track time away from the next boundary, so the
    // frozen bucket cannot move by itself.
    rig.wait_up_to(30, "first quantum", |r| r.reading(node).position_ms >= 250);
    rig.transport(node, MediaAction::Pause);
    rig.wait(|r| r.reading(node).phase == MediaPhase::Paused);
    let frozen = rig.reading(node).position_ms;
    for _ in 0..30 {
        rig.tick();
        assert_eq!(
            rig.reading(node).position_ms,
            frozen,
            "the paused position moved"
        );
    }

    // Resume lands on the same bucket, then moves forward again.
    rig.play(node);
    rig.wait(|r| r.reading(node).phase == MediaPhase::Playing);
    assert_eq!(
        rig.reading(node).position_ms,
        frozen,
        "the resume did not continue from the frozen position"
    );
    rig.wait_up_to(30, "position advancing after resume", |r| {
        r.reading(node).position_ms > frozen
    });
}

#[test]
fn a_seek_jumps_the_playing_track_forward_without_flashing_paused() {
    let mut rig = Rig::new();
    rig.start();
    let node = rig.add_media_chain();
    rig.set_tracks(node, &[WAV_FIXTURE]);
    rig.play(node);
    rig.wait_up_to(30, "past 500 ms", |r| {
        r.reading(node).phase == MediaPhase::Playing && r.reading(node).position_ms >= 500
    });

    rig.transport(node, MediaAction::Seek { position_ms: 1_500 });
    // One tick so the fold reads the engine *after* the jump: the reported
    // position must hold the target (not regress to the pre-seek playback),
    // and every reading in the window keeps the phase Playing — a seek is
    // never reported as a pause.
    rig.tick();
    rig.wait_up_to(30, "position holding the seek target", |r| {
        let reading = r.reading(node);
        assert_eq!(reading.phase, MediaPhase::Playing, "a seek is not a pause");
        reading.position_ms >= 1_500
    });
    for _ in 0..3 {
        rig.tick();
        let reading = rig.reading(node);
        assert_eq!(reading.phase, MediaPhase::Playing);
        assert!(
            reading.position_ms >= 1_500,
            "the seeked position regressed: {reading:?}"
        );
    }

    // ~500 ms of track remain past the target; the line plays them out and
    // reaches the natural end.
    rig.wait_up_to(30, "end of track after the seek", |r| {
        r.reading(node).phase == MediaPhase::Stopped
    });
}

#[test]
fn next_switches_to_the_second_track_and_the_graph_cursor_follows() {
    let mut rig = Rig::new();
    rig.start();
    let node = rig.add_media_chain();
    // Two different fixtures: identical paths dedupe in the edit layer.
    rig.set_tracks(node, &[WAV_FIXTURE, FLAC_FIXTURE]);
    rig.play(node);
    rig.wait_up_to(30, "first track a second in", |r| {
        r.reading(node).phase == MediaPhase::Playing && r.reading(node).position_ms >= 1_000
    });

    rig.transport(node, MediaAction::Next);
    // The switch (drain, open, prefill) is not reported as a pause, and the
    // new track's readings never inherit the old position or length.
    rig.wait_up_to(30, "second track playing", |r| {
        let reading = r.reading(node);
        let card = r.card(node);
        assert_ne!(reading.phase, MediaPhase::Paused, "a switch is not a pause");
        assert!(
            reading.position_ms < 1_000,
            "the new track restarts from zero instead of the old position: {reading:?}"
        );
        reading.phase == MediaPhase::Playing
            && reading.current == Some(1)
            && card.current == Some(1)
            && reading.position_ms >= 250
    });
    // The runtime cursor was checkpointed into the persisted media state.
    assert_eq!(rig.media_state(node).current, Some(1));
}

#[test]
fn a_missing_track_in_the_middle_is_marked_on_the_card_and_skipped() {
    let mut rig = Rig::new();
    rig.start();
    let node = rig.add_media_chain();
    let root = TempRoot::new("skip-missing");
    let gone = root.path().join("vanished.flac");
    rig.set_tracks(node, &[WAV_FIXTURE, &gone.to_string_lossy(), FLAC_FIXTURE]);
    rig.play(node);
    rig.wait_up_to(30, "Playing", |r| {
        r.reading(node).phase == MediaPhase::Playing
    });

    // The second track cannot open: the card marks it and playback goes on
    // with the third instead of stopping on a failure.
    rig.wait_up_to(30, "third track playing", |r| {
        let reading = r.reading(node);
        reading.phase == MediaPhase::Playing && reading.current == Some(2)
    });
    assert_eq!(rig.card(node).missing, vec![1]);
    assert_eq!(rig.reading(node).error, None);
    assert_eq!(rig.media_state(node).current, Some(2));
}

#[test]
fn sequential_playback_advances_to_the_next_track_and_stops_at_the_end() {
    let mut rig = Rig::new();
    rig.start();
    let node = rig.add_media_chain();
    rig.set_tracks(node, &[WAV_FIXTURE, FLAC_FIXTURE]);
    rig.play(node);

    // Two 2-second fixtures play back to back in real time (~4-5 s with the
    // switch drains); the budget only covers scheduling jitter.
    rig.wait_up_to(30, "second track playing", |r| {
        r.reading(node).current == Some(1) && r.reading(node).phase == MediaPhase::Playing
    });
    rig.wait_up_to(30, "end of list", |r| {
        r.reading(node).phase == MediaPhase::Stopped
    });
    // The selection stays on the last track after the automatic stop.
    assert_eq!(rig.card(node).current, Some(1));
    assert_eq!(rig.media_state(node).current, Some(1));
    // The session survives the stop parked for its node.
    assert!(rig.driver.playback_sessions.contains_key(&node));
}

#[test]
fn play_without_running_audio_fails_with_the_audio_cause() {
    let mut rig = Rig::new();
    // No `start`: the driver owns no audio session, so the transport must
    // refuse honestly instead of pretending to play.
    rig.request(AppRequest::EditGraph(GraphEdit::AddNode {
        kind: NodeKind::MediaPlaylist,
        channels: 2,
    }));
    let node = rig
        .c
        .graph
        .snapshot_ref()
        .nodes
        .iter()
        .find(|state| state.media.is_some())
        .expect("the new media node carries playlist state")
        .id;
    rig.set_tracks(node, &[WAV_FIXTURE]);
    rig.play(node);

    let reading = rig.reading(node);
    assert_eq!(reading.phase, MediaPhase::Failed);
    assert_eq!(reading.error, Some(fault_causes::MEDIA_AUDIO_NOT_RUNNING));
    assert_eq!(rig.card(node).phase, MediaPhase::Failed);
    // The published snapshot carries the same story, and no session exists.
    let snapshot = crate::service::snapshot(&rig.c);
    let reading = snapshot
        .media
        .iter()
        .find(|reading| reading.node == node)
        .expect("media reading published");
    assert_eq!(reading.error, Some(fault_causes::MEDIA_AUDIO_NOT_RUNNING));
    assert!(rig.driver.playback_sessions.is_empty());
}

#[test]
fn a_missing_track_fails_the_line_marks_it_missing_and_recovers_when_the_file_returns() {
    let mut rig = Rig::new();
    rig.start();
    let node = rig.add_media_chain();
    let root = TempRoot::new("missing-track");
    let gone = root.path().join("vanished.wav");
    rig.set_tracks(node, &[&gone.to_string_lossy()]);
    rig.play(node);

    // The worker's open fails and the fold reports it: the cause and the
    // missing mark stay on the line while the parked session keeps reading
    // Idle.
    rig.wait(|r| r.reading(node).error == Some(fault_causes::MEDIA_FILE_UNREADABLE));
    assert_eq!(rig.reading(node).phase, MediaPhase::Failed);
    assert_eq!(rig.card(node).missing, vec![0]);
    for _ in 0..50 {
        rig.tick();
    }
    assert_eq!(rig.reading(node).phase, MediaPhase::Failed);
    assert_eq!(
        rig.reading(node).error,
        Some(fault_causes::MEDIA_FILE_UNREADABLE)
    );
    assert_eq!(rig.card(node).missing, vec![0]);

    // The file returns: the round-robin probe clears the mark within a
    // couple of probe intervals.
    fs::copy(WAV_FIXTURE, &gone).expect("restore the track file");
    rig.wait_up_to(30, "missing cleared", |r| r.card(node).missing.is_empty());

    // The failure story lasts until a transport action replaces it.
    rig.play(node);
    rig.wait_up_to(30, "Playing after the file returned", |r| {
        r.reading(node).phase == MediaPhase::Playing
    });
    assert_eq!(rig.reading(node).error, None);
}

#[test]
fn removing_the_media_node_drops_its_session_on_the_cleanup_lane() {
    let mut rig = Rig::new();
    rig.start();
    let node = rig.add_media_chain();
    rig.set_tracks(node, &[WAV_FIXTURE]);
    rig.play(node);
    rig.wait_up_to(30, "Playing", |r| {
        r.reading(node).phase == MediaPhase::Playing
    });

    rig.request(AppRequest::EditGraph(GraphEdit::RemoveNode(node)));
    rig.wait(|r| r.driver.playback_sessions.is_empty());
    // The drop runs on the cleanup worker and joins the session's thread.
    rig.wait(|r| r.pool.is_idle() && r.c.pending_jobs() == 0);
    // The line went with the node; nothing stays behind.
    assert!(
        rig.c
            .media_playback
            .runtime()
            .iter()
            .all(|reading| reading.node != node)
    );
}

/// Swap the audio owner the way
/// `recording_survives_owner_swaps_and_continues_the_same_file` does: a
/// transport-level settings change plus an explicit apply retires the owner
/// and reopens under a new generation. Returns the retired generation.
fn swap_owner(rig: &mut Rig) -> u64 {
    let generation = rig.c.core.generation();
    let mut settings = AudioSettings::default();
    settings.processing.block_frames = 512;
    rig.request(AppRequest::SetAudioSettings(settings));
    rig.request(AppRequest::ApplyGraph);
    generation.0
}

#[test]
fn an_owner_swap_holds_a_playing_line_paused_and_resumes_it_on_the_replacement() {
    let mut rig = Rig::new();
    rig.start();
    let node = rig.add_media_chain();
    rig.set_tracks(node, &[WAV_FIXTURE]);
    rig.play(node);
    rig.wait_up_to(30, "first quantum", |r| {
        r.reading(node).phase == MediaPhase::Playing && r.reading(node).position_ms >= 250
    });
    let before = rig.reading(node).position_ms;

    let generation = swap_owner(&mut rig);
    // The swap holds the line paused on its last reading: the card never
    // claims a sound the retired owner cannot produce. (Paused is only
    // reachable here through the hold — the line was playing.)
    rig.wait_up_to(30, "held Paused across the swap", |r| {
        r.card(node).phase == MediaPhase::Paused
    });
    assert_ne!(rig.c.core.generation().0, generation);
    assert_eq!(rig.reading(node).current, Some(0));

    // The replacement owner resumes the held track from where the listener
    // actually was.
    rig.wait_up_to(30, "Playing again on the replacement owner", |r| {
        r.c.core.generation().0 != generation && r.reading(node).phase == MediaPhase::Playing
    });
    assert_eq!(rig.reading(node).current, Some(0));
    let after = rig.reading(node).position_ms;
    // The reattach seeks to the heard position; the only allowed rewind is
    // one ring of queued audio (1024 frames at 48 kHz) plus scheduling
    // slack.
    let ring_ms: u32 = 1_024 * 1_000 / 48_000;
    assert!(
        after + ring_ms + 1_000 >= before,
        "the rebind rewound further than one ring: before={before} after={after}"
    );
    rig.wait_up_to(30, "position advancing after the rebind", |r| {
        r.reading(node).position_ms > after
    });
}

#[test]
fn a_paused_line_stays_paused_across_an_owner_swap_and_resumes_on_demand() {
    let mut rig = Rig::new();
    rig.start();
    let node = rig.add_media_chain();
    rig.set_tracks(node, &[WAV_FIXTURE]);
    rig.play(node);
    rig.wait_up_to(30, "first quantum", |r| {
        r.reading(node).phase == MediaPhase::Playing && r.reading(node).position_ms >= 250
    });
    rig.transport(node, MediaAction::Pause);
    rig.wait(|r| r.reading(node).phase == MediaPhase::Paused);
    let frozen = rig.reading(node).position_ms;

    let generation = swap_owner(&mut rig);
    rig.wait_up_to(30, "replacement owner running", |r| {
        r.c.core.generation().0 != generation && r.c.core.phase() == SessionPhase::Running
    });
    // The rebind does not auto-resume a paused line, and the position
    // returns to the frozen bucket. The reattach window itself briefly
    // republishes the position while the worker seeks and prefills the
    // fresh ring, so the settle is waited out instead of asserted
    // immediately.
    rig.wait_up_to(30, "Paused back on the frozen bucket", |r| {
        r.reading(node).phase == MediaPhase::Paused && r.reading(node).position_ms == frozen
    });
    for _ in 0..10 {
        rig.tick();
        assert_eq!(rig.reading(node).phase, MediaPhase::Paused);
        assert_eq!(rig.reading(node).position_ms, frozen);
    }

    // The reattached session answers a plain resume and continues from the
    // frozen position.
    rig.play(node);
    rig.wait(|r| r.reading(node).phase == MediaPhase::Playing);
    assert_eq!(
        rig.reading(node).position_ms,
        frozen,
        "the resume did not continue from the frozen position"
    );
    rig.wait_up_to(30, "position advancing after the resume", |r| {
        r.reading(node).position_ms > frozen
    });
}

#[test]
fn exiting_stops_every_playback_session_and_drains_the_service() {
    let mut rig = Rig::new();
    rig.start();
    let node = rig.add_media_chain();
    rig.set_tracks(node, &[WAV_FIXTURE]);
    rig.play(node);
    rig.wait_up_to(30, "Playing", |r| {
        r.reading(node).phase == MediaPhase::Playing
    });

    // Same exit ritual as
    // `export_presence_does_not_open_gate_until_engine_confirms_and_exit_revokes_it`:
    // begin_exit on the core and the driver, then wait the drain out.
    rig.c.core.begin_exit();
    rig.driver.begin_exit(&mut rig.c, &mut rig.pool);
    // `retire_playbacks` ran synchronously inside `retire()`: the session
    // map is empty and the line's story is closed with a `Stopped` reading
    // that keeps the selection on the last track.
    assert!(rig.driver.playback_sessions.is_empty());
    let reading = rig.reading(node);
    assert_eq!(reading.phase, MediaPhase::Stopped);
    assert_eq!(reading.position_ms, 0);
    assert_eq!(reading.current, Some(0));
    rig.wait_up_to(60, "exit drain", |r| {
        r.driver.is_drained() && r.pool.is_idle() && r.c.pending_jobs() == 0
    });
}

#[test]
fn a_media_node_removed_before_an_owner_swap_leaves_no_session_behind() {
    let mut rig = Rig::new();
    rig.start();
    let node = rig.add_media_chain();
    rig.set_tracks(node, &[WAV_FIXTURE]);
    rig.play(node);
    rig.wait_up_to(30, "Playing", |r| {
        r.reading(node).phase == MediaPhase::Playing
    });

    // The node — and with it the session and the endpoint slot — is gone
    // before the owner is replaced: nothing to detach, nothing to rebind.
    rig.request(AppRequest::EditGraph(GraphEdit::RemoveNode(node)));
    rig.wait(|r| r.driver.playback_sessions.is_empty());
    rig.wait(|r| r.pool.is_idle() && r.c.pending_jobs() == 0);

    let generation = swap_owner(&mut rig);
    rig.wait_up_to(30, "replacement owner running", |r| {
        r.c.core.generation().0 != generation && r.c.core.phase() == SessionPhase::Running
    });
    for _ in 0..10 {
        rig.tick();
    }
    assert!(rig.driver.playback_sessions.is_empty());
    assert!(
        rig.c
            .media_playback
            .runtime()
            .iter()
            .all(|reading| reading.node != node)
    );
}

#[test]
fn an_unclaimable_media_lease_fails_the_line_instead_of_claiming_to_play() {
    let mut rig = Rig::new();
    rig.start();
    let node = rig.add_media_chain();
    rig.set_tracks(node, &[WAV_FIXTURE]);
    // An exited worker leaves its claimed control half behind with no session
    // to return it, and every later claim gets `WouldBlock`. Killing the
    // app-side worker is not reachable from this crate, so the same state is
    // staged directly: the endpoint's half is taken and held outside the
    // session map.
    let handle = rig.media_handle(node);
    let _claimed = handle.claim_feed().expect("the endpoint is unclaimed");
    rig.play(node);
    // The claim cannot be re-armed on this endpoint generation, so a later
    // tick could only repeat the refusal: the line must fail with a cause
    // instead of reporting a playback that never starts.
    rig.wait(|r| r.reading(node).phase == MediaPhase::Failed);
    assert_eq!(
        rig.reading(node).error,
        Some(fault_causes::MEDIA_PLAYER_UNAVAILABLE)
    );
    assert!(rig.driver.playback_sessions.is_empty());
}

#[test]
fn a_returned_media_lease_lets_the_next_transport_action_spawn_again() {
    let mut rig = Rig::new();
    rig.start();
    let node = rig.add_media_chain();
    rig.set_tracks(node, &[WAV_FIXTURE]);
    // A session that cannot serve a replacement transport hands its claimed
    // half back to the endpoint: the engine returns it from `reattach` and
    // `release_feed` parks it. Stage that handoff through the same engine
    // path, then let the ordinary start path claim it.
    let handle = rig.media_handle(node);
    let claimed = handle.claim_feed().expect("the endpoint is unclaimed");
    assert!(
        handle.release_feed(claimed),
        "the endpoint still owns the slot"
    );

    rig.play(node);
    rig.wait_up_to(30, "Playing on the returned half", |r| {
        r.reading(node).phase == MediaPhase::Playing
    });
    assert!(rig.driver.playback_sessions.contains_key(&node));
}
