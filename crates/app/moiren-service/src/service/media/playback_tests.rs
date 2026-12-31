//! Behavior tests for the playback-line state machine. Graphs are built the
//! plain way (AddNode on the default service graph), then each test mutates
//! its own `GraphSnapshot` value's media state directly, so no case depends
//! on edit-journal behavior outside this module. Shuffle randomness is
//! injected as a seeded generator for deterministic orderings.

use super::*;
use crate::service::fault_causes::MEDIA_FORMAT_UNSUPPORTED;
use crate::service::{GraphEdit, MediaEdit, PlayMode, ServiceGraph};
use moiren_core::graph::NodeKind;
use std::path::PathBuf;

fn track(index: usize) -> Track {
    // Forward slashes keep the derived title (`"{index}"`) identical on every
    // host: a backslash is not a path separator on Linux.
    Track::from_path(
        &PathBuf::from(format!("C:/music/{index}.mp3")),
        Some(index as u64),
    )
}

/// A fresh snapshot with one media node appended to the fixed session chain,
/// whose active list holds `count` tracks. Returns the snapshot and the
/// media node's id.
fn snapshot_with_tracks(count: usize) -> (GraphSnapshot, NodeId) {
    let mut service = ServiceGraph::default();
    service
        .edit(GraphEdit::AddNode {
            kind: NodeKind::MediaPlaylist,
            channels: 2,
        })
        .expect("a media node is accepted");
    let mut snapshot = service.snapshot();
    let entry = snapshot
        .nodes
        .iter_mut()
        .find(|node| node.media.is_some())
        .expect("the media node");
    let node = entry.id;
    entry
        .media
        .as_mut()
        .expect("media state")
        .apply(MediaEdit::AddTracks {
            playlist: 0,
            tracks: (0..count).map(track).collect(),
            at: None,
        })
        .expect("tracks are seeded");
    (snapshot, node)
}

/// Like [`snapshot_with_tracks`], but with two media nodes.
fn snapshot_with_two_media_nodes() -> (GraphSnapshot, NodeId, NodeId) {
    let mut service = ServiceGraph::default();
    for _ in 0..2 {
        service
            .edit(GraphEdit::AddNode {
                kind: NodeKind::MediaPlaylist,
                channels: 2,
            })
            .expect("a media node is accepted");
    }
    let mut snapshot = service.snapshot();
    let ids: Vec<NodeId> = snapshot
        .nodes
        .iter()
        .filter(|node| node.media.is_some())
        .map(|node| node.id)
        .collect();
    for (index, id) in ids.iter().enumerate() {
        node_media_mut(&mut snapshot, *id)
            .apply(MediaEdit::AddTracks {
                playlist: 0,
                tracks: (0..2).map(|t| track(t + index)).collect(),
                at: None,
            })
            .expect("tracks are seeded");
    }
    (snapshot, ids[0], ids[1])
}

fn node_media_mut(snapshot: &mut GraphSnapshot, node: NodeId) -> &mut MediaState {
    snapshot
        .nodes
        .iter_mut()
        .find(|entry| entry.id == node)
        .expect("media node")
        .media
        .as_mut()
        .expect("media state")
}

fn card_of(lines: &PlaybackLines, snapshot: &GraphSnapshot, node: NodeId) -> MediaCard {
    lines
        .cards(snapshot)
        .into_iter()
        .find(|card| card.node == node)
        .expect("a media card")
}

fn reading_of(lines: &PlaybackLines, node: NodeId) -> MediaSnapshot {
    lines
        .runtime()
        .into_iter()
        .find(|reading| reading.node == node)
        .expect("a runtime reading")
}

/// Swap the line's random source for a seeded one; the line must already
/// exist (call after `sync_graph`).
fn seed_rng(lines: &mut PlaybackLines, node: NodeId, seed: u64) {
    lines.lines.get_mut(&node).expect("line").rng = ShuffleRng::seeded(seed);
}

/// Set the play mode through a persisted-state edit on the snapshot.
fn set_mode(snapshot: &mut GraphSnapshot, node: NodeId, mode: PlayMode) {
    node_media_mut(snapshot, node)
        .apply(MediaEdit::SetMode(mode))
        .expect("the mode is set");
}

#[test]
fn empty_list_actions_do_nothing_and_stay_stopped() {
    let (snapshot, node) = snapshot_with_tracks(0);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    for action in [
        MediaAction::Play,
        MediaAction::Next,
        MediaAction::Prev,
        MediaAction::Select(0),
    ] {
        assert_eq!(
            lines.action(node, action, &snapshot, true),
            None,
            "{action:?} on an empty list"
        );
    }
    let card = card_of(&lines, &snapshot, node);
    assert_eq!(card.phase, MediaPhase::Stopped);
    assert_eq!(card.current, None);
    assert_eq!(reading_of(&lines, node).error, None, "no failure either");
}

#[test]
fn play_starts_the_selected_track_or_the_first_without_a_selection() {
    let (mut snapshot, node) = snapshot_with_tracks(3);
    node_media_mut(&mut snapshot, node).current = Some(2);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    assert_eq!(
        lines.action(node, MediaAction::Play, &snapshot, true),
        Some(PlayerCommand::Start { index: 2 })
    );
    let card = card_of(&lines, &snapshot, node);
    assert_eq!(card.phase, MediaPhase::Playing);
    assert_eq!(card.current, Some(2));
    assert_eq!(lines.selection(node), Some(2));

    // Without a selection the first track starts.
    let (snapshot, node) = snapshot_with_tracks(3);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    assert_eq!(
        lines.action(node, MediaAction::Play, &snapshot, true),
        Some(PlayerCommand::Start { index: 0 })
    );
}

#[test]
fn play_while_playing_is_ignored_and_a_paused_play_resumes() {
    let (snapshot, node) = snapshot_with_tracks(2);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    assert_eq!(
        lines.action(node, MediaAction::Play, &snapshot, true),
        Some(PlayerCommand::Start { index: 0 })
    );
    assert_eq!(
        lines.action(node, MediaAction::Play, &snapshot, true),
        None,
        "playing a playing line is a no-op"
    );
    assert_eq!(
        lines.action(node, MediaAction::Pause, &snapshot, true),
        Some(PlayerCommand::Pause)
    );
    assert_eq!(card_of(&lines, &snapshot, node).phase, MediaPhase::Paused);
    assert_eq!(
        lines.action(node, MediaAction::Play, &snapshot, true),
        Some(PlayerCommand::Resume)
    );
    assert_eq!(card_of(&lines, &snapshot, node).phase, MediaPhase::Playing);
}

#[test]
fn play_without_running_audio_fails_with_the_audio_cause() {
    let (snapshot, node) = snapshot_with_tracks(2);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    assert_eq!(
        lines.action(node, MediaAction::Play, &snapshot, false),
        None
    );
    let card = card_of(&lines, &snapshot, node);
    assert_eq!(card.phase, MediaPhase::Failed);
    assert_eq!(
        reading_of(&lines, node).error,
        Some(MEDIA_AUDIO_NOT_RUNNING)
    );
}

#[test]
fn play_on_a_missing_selected_track_fails_with_the_file_cause() {
    let (mut snapshot, node) = snapshot_with_tracks(3);
    node_media_mut(&mut snapshot, node).current = Some(1);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    lines.mark_missing(node, 1);
    assert_eq!(lines.action(node, MediaAction::Play, &snapshot, true), None);
    let card = card_of(&lines, &snapshot, node);
    assert_eq!(card.phase, MediaPhase::Failed);
    assert_eq!(reading_of(&lines, node).error, Some(MEDIA_FILE_UNREADABLE));

    // Selecting the missing track fails the same way.
    let (snapshot, node) = snapshot_with_tracks(3);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    lines.mark_missing(node, 1);
    assert_eq!(
        lines.action(node, MediaAction::Select(1), &snapshot, true),
        None
    );
    assert_eq!(reading_of(&lines, node).error, Some(MEDIA_FILE_UNREADABLE));
}

#[test]
fn sequential_next_cycles_back_to_the_first_track_after_the_last() {
    let (snapshot, node) = snapshot_with_tracks(3);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    assert_eq!(
        lines.action(node, MediaAction::Play, &snapshot, true),
        Some(PlayerCommand::Start { index: 0 })
    );
    assert_eq!(
        lines.action(node, MediaAction::Next, &snapshot, true),
        Some(PlayerCommand::Start { index: 1 })
    );
    assert_eq!(
        lines.action(node, MediaAction::Next, &snapshot, true),
        Some(PlayerCommand::Start { index: 2 })
    );
    assert_eq!(
        lines.action(node, MediaAction::Next, &snapshot, true),
        Some(PlayerCommand::Start { index: 0 }),
        "next from the last track wraps to the first"
    );
    assert_eq!(
        lines.action(node, MediaAction::Prev, &snapshot, true),
        Some(PlayerCommand::Start { index: 2 })
    );
}

#[test]
fn sequential_finished_advances_to_the_end_then_stops_on_the_last_track() {
    let (snapshot, node) = snapshot_with_tracks(3);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    lines.action(node, MediaAction::Play, &snapshot, true);
    assert_eq!(
        lines.finished(node, &snapshot),
        Some(PlayerCommand::Start { index: 1 })
    );
    assert_eq!(
        lines.finished(node, &snapshot),
        Some(PlayerCommand::Start { index: 2 })
    );
    assert_eq!(
        lines.finished(node, &snapshot),
        None,
        "the end of a sequential list stops"
    );
    let card = card_of(&lines, &snapshot, node);
    assert_eq!(card.phase, MediaPhase::Stopped);
    assert_eq!(card.current, Some(2), "selection stays on the last track");
    assert_eq!(lines.selection(node), Some(2));
}

#[test]
fn list_loop_finished_on_the_last_track_wraps_to_the_first() {
    let (mut snapshot, node) = snapshot_with_tracks(2);
    set_mode(&mut snapshot, node, PlayMode::ListLoop);
    node_media_mut(&mut snapshot, node).current = Some(1);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    assert_eq!(
        lines.action(node, MediaAction::Play, &snapshot, true),
        Some(PlayerCommand::Start { index: 1 })
    );
    assert_eq!(
        lines.finished(node, &snapshot),
        Some(PlayerCommand::Start { index: 0 })
    );
}

#[test]
fn single_loop_finished_restarts_the_track_that_just_finished() {
    let (mut snapshot, node) = snapshot_with_tracks(2);
    set_mode(&mut snapshot, node, PlayMode::SingleLoop);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    assert_eq!(
        lines.action(node, MediaAction::Play, &snapshot, true),
        Some(PlayerCommand::Start { index: 0 })
    );
    // The engine replays seamlessly in this mode; a reported Finished still
    // restarts the same track.
    assert_eq!(
        lines.finished(node, &snapshot),
        Some(PlayerCommand::Start { index: 0 })
    );
}

#[test]
fn shuffle_next_never_repeats_adjacent_tracks_and_prev_round_trips() {
    let (mut snapshot, node) = snapshot_with_tracks(5);
    set_mode(&mut snapshot, node, PlayMode::Shuffle);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    seed_rng(&mut lines, node, 42);
    let PlayerCommand::Start {
        index: mut previous,
    } = lines
        .action(node, MediaAction::Play, &snapshot, true)
        .expect("play starts")
    else {
        panic!("play returns a start command");
    };
    let mut history = vec![previous];
    for step_index in 0..30 {
        let Some(PlayerCommand::Start { index }) =
            lines.action(node, MediaAction::Next, &snapshot, true)
        else {
            panic!("shuffle next keeps playing at step {step_index}");
        };
        assert_ne!(index, previous, "adjacent shuffle draws differ");
        history.push(index);
        previous = index;
    }
    // Prev undoes the walk one step at a time, all the way back.
    for expected in history.iter().rev().skip(1) {
        let Some(PlayerCommand::Start { index }) =
            lines.action(node, MediaAction::Prev, &snapshot, true)
        else {
            panic!("shuffle prev keeps playing");
        };
        assert_eq!(index, *expected, "prev round-trips the next walk");
    }
}

#[test]
fn shuffle_bag_drains_completely_before_it_is_refilled() {
    let (mut snapshot, node) = snapshot_with_tracks(4);
    set_mode(&mut snapshot, node, PlayMode::Shuffle);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    seed_rng(&mut lines, node, 7);
    let bag_len = |lines: &PlaybackLines, node: NodeId| {
        lines.lines.get(&node).expect("line").shuffle.bag.len()
    };
    lines.action(node, MediaAction::Play, &snapshot, true);
    assert_eq!(bag_len(&lines, node), 3, "play drew from a fresh bag of 4");
    lines.action(node, MediaAction::Next, &snapshot, true);
    assert_eq!(bag_len(&lines, node), 2);
    lines.action(node, MediaAction::Next, &snapshot, true);
    assert_eq!(bag_len(&lines, node), 1);
    lines.action(node, MediaAction::Next, &snapshot, true);
    assert_eq!(bag_len(&lines, node), 0, "the bag drains completely");
    lines.action(node, MediaAction::Next, &snapshot, true);
    assert_eq!(bag_len(&lines, node), 3, "only an empty bag is refilled");
}

#[test]
fn next_prev_and_finished_skip_missing_tracks_and_all_missing_play_fails() {
    let (snapshot, node) = snapshot_with_tracks(3);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    lines.mark_missing(node, 1);
    assert_eq!(
        lines.action(node, MediaAction::Play, &snapshot, true),
        Some(PlayerCommand::Start { index: 0 })
    );
    assert_eq!(
        lines.action(node, MediaAction::Next, &snapshot, true),
        Some(PlayerCommand::Start { index: 2 }),
        "next jumps over the missing track"
    );
    assert_eq!(
        lines.action(node, MediaAction::Prev, &snapshot, true),
        Some(PlayerCommand::Start { index: 0 }),
        "prev jumps back over the missing track"
    );
    assert_eq!(
        lines.finished(node, &snapshot),
        Some(PlayerCommand::Start { index: 2 }),
        "continuation skips the missing track"
    );
    // Run the list out, then take every track away: play fails honestly.
    assert_eq!(lines.finished(node, &snapshot), None);
    lines.mark_missing(node, 0);
    lines.mark_missing(node, 2);
    assert_eq!(lines.action(node, MediaAction::Play, &snapshot, true), None);
    assert_eq!(card_of(&lines, &snapshot, node).phase, MediaPhase::Failed);
    assert_eq!(reading_of(&lines, node).error, Some(MEDIA_FILE_UNREADABLE));
}

#[test]
fn paused_next_loads_the_next_track_paused() {
    let (snapshot, node) = snapshot_with_tracks(3);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    lines.action(node, MediaAction::Play, &snapshot, true);
    lines.action(node, MediaAction::Pause, &snapshot, true);
    assert_eq!(
        lines.action(node, MediaAction::Next, &snapshot, true),
        Some(PlayerCommand::LoadPaused { index: 1 })
    );
    let card = card_of(&lines, &snapshot, node);
    assert_eq!(card.phase, MediaPhase::Paused);
    assert_eq!(card.current, Some(1));
}

#[test]
fn toggle_pauses_playing_and_plays_everything_else() {
    let (snapshot, node) = snapshot_with_tracks(2);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    // Stopped toggles to play.
    assert_eq!(
        lines.action(node, MediaAction::Toggle, &snapshot, true),
        Some(PlayerCommand::Start { index: 0 })
    );
    // Playing toggles to pause.
    assert_eq!(
        lines.action(node, MediaAction::Toggle, &snapshot, true),
        Some(PlayerCommand::Pause)
    );
    // Paused toggles to resume.
    assert_eq!(
        lines.action(node, MediaAction::Toggle, &snapshot, true),
        Some(PlayerCommand::Resume)
    );
    // Failed toggles to a fresh play.
    lines.fail(node, MEDIA_FILE_UNREADABLE);
    assert_eq!(
        lines.action(node, MediaAction::Toggle, &snapshot, true),
        Some(PlayerCommand::Start { index: 0 })
    );
}

#[test]
fn a_seek_while_playing_moves_the_reported_position_and_keeps_playing() {
    let (snapshot, node) = snapshot_with_tracks(2);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    lines.action(node, MediaAction::Play, &snapshot, true);
    lines.observe(node, MediaPhase::Playing, 500, Some(2_000), 0);
    assert_eq!(
        lines.action(
            node,
            MediaAction::Seek { position_ms: 1_000 },
            &snapshot,
            true
        ),
        Some(PlayerCommand::Seek { position_ms: 1_000 })
    );
    // The phase is kept: a seek never masquerades as a pause or a restart.
    let card = card_of(&lines, &snapshot, node);
    assert_eq!(card.phase, MediaPhase::Playing);
    assert_eq!(card.current, Some(0));
    // The reported position reads the target from the call on; the engine's
    // later observations confirm it.
    let reading = reading_of(&lines, node);
    assert_eq!(reading.phase, MediaPhase::Playing);
    assert_eq!(reading.position_ms, 1_000);
    assert_eq!(reading.duration_ms, Some(2_000));
}

#[test]
fn a_seek_while_paused_holds_the_phase_and_moves_the_reported_position() {
    let (snapshot, node) = snapshot_with_tracks(2);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    lines.action(node, MediaAction::Play, &snapshot, true);
    lines.action(node, MediaAction::Pause, &snapshot, true);
    lines.observe(node, MediaPhase::Paused, 250, Some(2_000), 0);
    assert_eq!(
        lines.action(
            node,
            MediaAction::Seek { position_ms: 1_500 },
            &snapshot,
            true
        ),
        Some(PlayerCommand::Seek { position_ms: 1_500 })
    );
    let card = card_of(&lines, &snapshot, node);
    assert_eq!(card.phase, MediaPhase::Paused);
    assert_eq!(reading_of(&lines, node).position_ms, 1_500);
}

#[test]
fn a_seek_while_stopped_or_failed_is_a_no_op_that_keeps_the_position() {
    let (snapshot, node) = snapshot_with_tracks(2);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    assert_eq!(
        lines.action(
            node,
            MediaAction::Seek { position_ms: 1_000 },
            &snapshot,
            true
        ),
        None,
        "nothing is loaded while stopped"
    );
    assert_eq!(card_of(&lines, &snapshot, node).phase, MediaPhase::Stopped);
    assert_eq!(reading_of(&lines, node).position_ms, 0);
    assert_eq!(reading_of(&lines, node).error, None, "no failure either");

    // A failed line keeps its story: the seek neither adds to it nor clears
    // it, and it never starts playback on the user's behalf.
    lines.fail(node, MEDIA_FILE_UNREADABLE);
    assert_eq!(
        lines.action(
            node,
            MediaAction::Seek { position_ms: 1_000 },
            &snapshot,
            true
        ),
        None
    );
    assert_eq!(card_of(&lines, &snapshot, node).phase, MediaPhase::Failed);
    assert_eq!(reading_of(&lines, node).error, Some(MEDIA_FILE_UNREADABLE));
    assert_eq!(reading_of(&lines, node).position_ms, 0);
}

#[test]
fn a_seek_without_running_audio_fails_with_the_audio_cause() {
    let (snapshot, node) = snapshot_with_tracks(2);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    lines.action(node, MediaAction::Play, &snapshot, true);
    lines.observe(node, MediaPhase::Playing, 250, Some(2_000), 0);
    assert_eq!(
        lines.action(
            node,
            MediaAction::Seek { position_ms: 1_000 },
            &snapshot,
            false
        ),
        None
    );
    let card = card_of(&lines, &snapshot, node);
    assert_eq!(card.phase, MediaPhase::Failed);
    assert_eq!(
        reading_of(&lines, node).error,
        Some(MEDIA_AUDIO_NOT_RUNNING)
    );
    // The reported position did not move to the refused target.
    assert_eq!(reading_of(&lines, node).position_ms, 250);
}

#[test]
fn a_seek_clamps_to_a_known_length_and_stays_put_while_the_length_is_unknown() {
    let (snapshot, node) = snapshot_with_tracks(2);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    lines.action(node, MediaAction::Play, &snapshot, true);
    // Unknown length: the requested position passes through unchanged.
    lines.observe(node, MediaPhase::Playing, 0, None, 0);
    assert_eq!(
        lines.action(
            node,
            MediaAction::Seek { position_ms: 5_000 },
            &snapshot,
            true
        ),
        Some(PlayerCommand::Seek { position_ms: 5_000 })
    );
    assert_eq!(reading_of(&lines, node).position_ms, 5_000);
    // Known length: the target is clamped to it.
    lines.observe(node, MediaPhase::Playing, 0, Some(1_000), 0);
    assert_eq!(
        lines.action(
            node,
            MediaAction::Seek { position_ms: 5_000 },
            &snapshot,
            true
        ),
        Some(PlayerCommand::Seek { position_ms: 1_000 })
    );
    assert_eq!(reading_of(&lines, node).position_ms, 1_000);
}

#[test]
fn prev_and_next_while_stopped_or_failed_only_move_the_selection() {
    let (snapshot, node) = snapshot_with_tracks(3);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    assert_eq!(lines.action(node, MediaAction::Next, &snapshot, true), None);
    assert_eq!(card_of(&lines, &snapshot, node).phase, MediaPhase::Stopped);
    assert_eq!(lines.selection(node), Some(0));
    assert_eq!(
        lines.action(node, MediaAction::Prev, &snapshot, true),
        None,
        "cyclic backward from the head lands on the tail"
    );
    assert_eq!(lines.selection(node), Some(2));
    assert_eq!(card_of(&lines, &snapshot, node).phase, MediaPhase::Stopped);

    // A failed line behaves the same: the phase is untouched by stepping.
    lines.fail(node, MEDIA_AUDIO_NOT_RUNNING);
    assert_eq!(lines.action(node, MediaAction::Next, &snapshot, true), None);
    assert_eq!(card_of(&lines, &snapshot, node).phase, MediaPhase::Failed);
    assert_eq!(lines.selection(node), Some(0));
}

#[test]
fn select_restarts_playing_loads_paused_and_only_selects_when_stopped() {
    let (snapshot, node) = snapshot_with_tracks(3);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    // Stopped: only the selection moves.
    assert_eq!(
        lines.action(node, MediaAction::Select(2), &snapshot, true),
        None
    );
    assert_eq!(card_of(&lines, &snapshot, node).current, Some(2));
    assert_eq!(card_of(&lines, &snapshot, node).phase, MediaPhase::Stopped);
    // Play starts the selected track.
    assert_eq!(
        lines.action(node, MediaAction::Play, &snapshot, true),
        Some(PlayerCommand::Start { index: 2 })
    );
    // Playing: select restarts with the chosen track.
    assert_eq!(
        lines.action(node, MediaAction::Select(0), &snapshot, true),
        Some(PlayerCommand::Start { index: 0 })
    );
    lines.action(node, MediaAction::Pause, &snapshot, true);
    // Paused: select loads the chosen track paused.
    assert_eq!(
        lines.action(node, MediaAction::Select(1), &snapshot, true),
        Some(PlayerCommand::LoadPaused { index: 1 })
    );
    let card = card_of(&lines, &snapshot, node);
    assert_eq!(card.phase, MediaPhase::Paused);
    assert_eq!(card.current, Some(1));
}

#[test]
fn select_out_of_range_is_ignored_in_every_phase() {
    let (snapshot, node) = snapshot_with_tracks(2);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    assert_eq!(
        lines.action(node, MediaAction::Select(2), &snapshot, true),
        None
    );
    assert_eq!(card_of(&lines, &snapshot, node).phase, MediaPhase::Stopped);
    assert_eq!(lines.selection(node), None);
    lines.action(node, MediaAction::Play, &snapshot, true);
    assert_eq!(
        lines.action(node, MediaAction::Select(9), &snapshot, true),
        None
    );
    assert_eq!(card_of(&lines, &snapshot, node).phase, MediaPhase::Playing);
    assert_eq!(lines.selection(node), Some(0));
}

#[test]
fn moving_the_playing_track_moves_the_card_highlight_to_the_new_index() {
    let (mut snapshot, node) = snapshot_with_tracks(3);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    node_media_mut(&mut snapshot, node).current = Some(1);
    lines.sync_graph(&snapshot);
    assert_eq!(
        lines.action(node, MediaAction::Play, &snapshot, true),
        Some(PlayerCommand::Start { index: 1 })
    );
    // The sounding track moves to the front of the list; audio keeps going
    // and the highlight follows the path to its new index.
    node_media_mut(&mut snapshot, node)
        .apply(MediaEdit::MoveTrack {
            playlist: 0,
            from: 1,
            to: 0,
        })
        .expect("the move applies");
    lines.sync_graph(&snapshot);
    let card = card_of(&lines, &snapshot, node);
    assert_eq!(card.phase, MediaPhase::Playing);
    assert_eq!(card.current, Some(0));
    assert_eq!(lines.selection(node), Some(0));
    // Finishing continues with what follows the moved track.
    assert_eq!(
        lines.finished(node, &snapshot),
        Some(PlayerCommand::Start { index: 1 })
    );
}

#[test]
fn removing_the_playing_track_clears_the_highlight_until_finished_continues() {
    let (mut snapshot, node) = snapshot_with_tracks(3);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    node_media_mut(&mut snapshot, node).current = Some(1);
    lines.sync_graph(&snapshot);
    lines.action(node, MediaAction::Play, &snapshot, true);
    node_media_mut(&mut snapshot, node)
        .apply(MediaEdit::RemoveTrack {
            playlist: 0,
            index: 1,
        })
        .expect("the removal applies");
    lines.sync_graph(&snapshot);
    let card = card_of(&lines, &snapshot, node);
    assert_eq!(card.phase, MediaPhase::Playing, "audio keeps sounding");
    assert_eq!(card.current, None, "the playing track left the list");
    assert_eq!(
        lines.selection(node),
        Some(1),
        "the stale index now names the successor track"
    );
    // Finishing the removed track continues with what followed it: the track
    // that shifted into the old index.
    assert_eq!(
        lines.finished(node, &snapshot),
        Some(PlayerCommand::Start { index: 1 })
    );
    assert_eq!(card_of(&lines, &snapshot, node).current, Some(1));
}

#[test]
fn engine_requiring_actions_fail_without_running_audio() {
    let (snapshot, node) = snapshot_with_tracks(3);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    lines.action(node, MediaAction::Play, &snapshot, true);
    // Holding a sounding track still needs the engine.
    assert_eq!(
        lines.action(node, MediaAction::Pause, &snapshot, false),
        None
    );
    assert_eq!(card_of(&lines, &snapshot, node).phase, MediaPhase::Failed);
    assert_eq!(
        reading_of(&lines, node).error,
        Some(MEDIA_AUDIO_NOT_RUNNING)
    );
    // Stepping while a track is held needs the engine too.
    lines.observe(node, MediaPhase::Playing, 0, None, 0);
    assert_eq!(
        lines.action(node, MediaAction::Next, &snapshot, false),
        None
    );
    assert_eq!(card_of(&lines, &snapshot, node).phase, MediaPhase::Failed);
    // And so does resuming from paused.
    lines.observe(node, MediaPhase::Paused, 0, None, 0);
    assert_eq!(
        lines.action(node, MediaAction::Play, &snapshot, false),
        None
    );
    assert_eq!(
        reading_of(&lines, node).error,
        Some(MEDIA_AUDIO_NOT_RUNNING)
    );
}

#[test]
fn observe_stopped_while_playing_returns_the_line_to_stopped_on_the_last_track() {
    let (snapshot, node) = snapshot_with_tracks(3);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    lines.action(node, MediaAction::Play, &snapshot, true);
    lines.observe(node, MediaPhase::Playing, 250, Some(1_000), 1);
    let reading = reading_of(&lines, node);
    assert_eq!(reading.phase, MediaPhase::Playing);
    assert_eq!(reading.position_ms, 250);
    assert_eq!(reading.duration_ms, Some(1_000));
    assert_eq!(reading.underruns, 1);
    // The engine session is gone: the line follows it to Stopped and keeps
    // the selection on the last track.
    lines.observe(node, MediaPhase::Stopped, 0, None, 5);
    let card = card_of(&lines, &snapshot, node);
    assert_eq!(card.phase, MediaPhase::Stopped);
    assert_eq!(card.current, Some(0));
    let reading = reading_of(&lines, node);
    assert_eq!(reading.position_ms, 0);
    assert_eq!(reading.duration_ms, None);
    assert_eq!(reading.underruns, 5);
}

#[test]
fn observe_clears_a_stale_failure_once_the_engine_reports_progress() {
    let (snapshot, node) = snapshot_with_tracks(2);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    lines.fail(node, MEDIA_AUDIO_NOT_RUNNING);
    assert_eq!(
        reading_of(&lines, node).error,
        Some(MEDIA_AUDIO_NOT_RUNNING)
    );
    lines.observe(node, MediaPhase::Playing, 250, Some(2_000), 0);
    let reading = reading_of(&lines, node);
    assert_eq!(reading.phase, MediaPhase::Playing);
    assert_eq!(reading.error, None);
    assert_eq!(reading.duration_ms, Some(2_000));
}

#[test]
fn finished_only_acts_on_a_playing_line() {
    let (snapshot, node) = snapshot_with_tracks(2);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    assert_eq!(
        lines.finished(node, &snapshot),
        None,
        "a stopped line has nothing to finish"
    );
    lines.action(node, MediaAction::Play, &snapshot, true);
    lines.action(node, MediaAction::Pause, &snapshot, true);
    assert_eq!(
        lines.finished(node, &snapshot),
        None,
        "a paused line never receives Finished"
    );
    assert_eq!(card_of(&lines, &snapshot, node).phase, MediaPhase::Paused);
    // A node without media state is equally inert.
    let bystander = snapshot.nodes[0].id;
    assert_eq!(lines.finished(bystander, &snapshot), None);
    assert_eq!(
        lines.action(bystander, MediaAction::Play, &snapshot, true),
        None
    );
}

#[test]
fn failed_marks_the_track_and_continues_with_its_successor_until_nothing_is_left() {
    let (snapshot, node) = snapshot_with_tracks(3);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    lines.action(node, MediaAction::Play, &snapshot, true);

    // The engine refuses the playing track: it is marked for the row warning
    // and the line moves on as if the track had finished.
    assert_eq!(
        lines.failed(node, &snapshot, MEDIA_FILE_UNREADABLE),
        Some(1)
    );
    let card = card_of(&lines, &snapshot, node);
    assert_eq!(card.phase, MediaPhase::Playing);
    assert_eq!(card.current, Some(1));
    assert_eq!(card.missing, vec![0]);
    assert_eq!(reading_of(&lines, node).error, None);
    assert_eq!(
        lines.failed(node, &snapshot, MEDIA_FILE_UNREADABLE),
        Some(2)
    );

    // The last track fails too: a sequential list has no successor, so the
    // line keeps the cause and highlights what failed.
    assert_eq!(lines.failed(node, &snapshot, MEDIA_FILE_UNREADABLE), None);
    let card = card_of(&lines, &snapshot, node);
    assert_eq!(card.phase, MediaPhase::Failed);
    assert_eq!(card.current, Some(2));
    assert_eq!(card.missing, vec![0, 1, 2]);
    assert_eq!(reading_of(&lines, node).error, Some(MEDIA_FILE_UNREADABLE));
}

#[test]
fn failed_in_list_loop_wraps_to_the_next_playable_track() {
    let (mut snapshot, node) = snapshot_with_tracks(3);
    set_mode(&mut snapshot, node, PlayMode::ListLoop);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    lines.action(node, MediaAction::Play, &snapshot, true);
    lines.action(node, MediaAction::Next, &snapshot, true);
    lines.action(node, MediaAction::Next, &snapshot, true);

    // The last track breaks: the loop wraps past it, and the skip does not
    // depend on why the track could not play.
    assert_eq!(
        lines.failed(node, &snapshot, MEDIA_FORMAT_UNSUPPORTED),
        Some(0)
    );
    assert_eq!(card_of(&lines, &snapshot, node).missing, vec![2]);
}

#[test]
fn failed_track_held_paused_marks_it_and_fails_the_line_without_skipping() {
    let (snapshot, node) = snapshot_with_tracks(3);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    lines.action(node, MediaAction::Play, &snapshot, true);
    lines.action(node, MediaAction::Pause, &snapshot, true);
    assert_eq!(
        lines.action(node, MediaAction::Select(2), &snapshot, true),
        Some(PlayerCommand::LoadPaused { index: 2 })
    );

    // Nothing was sounding, so there is nothing to continue: the line fails
    // and keeps the failed track as its identity.
    assert_eq!(lines.failed(node, &snapshot, MEDIA_FILE_UNREADABLE), None);
    let card = card_of(&lines, &snapshot, node);
    assert_eq!(card.phase, MediaPhase::Failed);
    assert_eq!(card.current, Some(2));
    assert_eq!(card.missing, vec![2]);
    assert_eq!(reading_of(&lines, node).error, Some(MEDIA_FILE_UNREADABLE));
}

#[test]
fn failed_track_that_left_the_list_continues_after_its_old_position() {
    let (mut snapshot, node) = snapshot_with_tracks(3);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    lines.action(node, MediaAction::Play, &snapshot, true);
    // The playing track is removed while it loads; the others shift down.
    node_media_mut(&mut snapshot, node)
        .apply(MediaEdit::RemoveTrack {
            playlist: 0,
            index: 0,
        })
        .expect("the removal applies");
    lines.sync_graph(&snapshot);

    // Its successor now sits at the old index, and there is nothing left to
    // mark.
    assert_eq!(
        lines.failed(node, &snapshot, MEDIA_FILE_UNREADABLE),
        Some(0)
    );
    let card = card_of(&lines, &snapshot, node);
    assert_eq!(card.phase, MediaPhase::Playing);
    assert!(card.missing.is_empty());
}

#[test]
fn failed_track_that_was_the_vanished_tail_fails_the_line() {
    let (mut snapshot, node) = snapshot_with_tracks(3);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    lines.action(node, MediaAction::Play, &snapshot, true);
    lines.action(node, MediaAction::Next, &snapshot, true);
    lines.action(node, MediaAction::Next, &snapshot, true);
    node_media_mut(&mut snapshot, node)
        .apply(MediaEdit::RemoveTrack {
            playlist: 0,
            index: 2,
        })
        .expect("the removal applies");
    lines.sync_graph(&snapshot);

    // A vanished tail has nothing to continue with.
    assert_eq!(lines.failed(node, &snapshot, MEDIA_FILE_UNREADABLE), None);
    assert_eq!(
        reading_of(&lines, node).phase,
        MediaPhase::Failed,
        "the line keeps the failure story"
    );
    assert!(card_of(&lines, &snapshot, node).missing.is_empty());
}

#[test]
fn sync_follows_the_persisted_selection_for_idle_lines_but_not_playing_ones() {
    let (mut snapshot, node) = snapshot_with_tracks(3);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    node_media_mut(&mut snapshot, node).current = Some(2);
    lines.sync_graph(&snapshot);
    assert_eq!(card_of(&lines, &snapshot, node).current, Some(2));
    // Start playing track 2, then detach the persisted selection (as a list
    // switch would): the playing line keeps its own identity.
    lines.action(node, MediaAction::Play, &snapshot, true);
    node_media_mut(&mut snapshot, node).current = None;
    lines.sync_graph(&snapshot);
    let card = card_of(&lines, &snapshot, node);
    assert_eq!(card.phase, MediaPhase::Playing);
    assert_eq!(card.current, Some(2));
    assert_eq!(lines.selection(node), Some(2));
}

#[test]
fn the_play_mode_is_read_from_the_graph_state_on_every_step() {
    let (mut snapshot, node) = snapshot_with_tracks(3);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    assert_eq!(
        lines.action(node, MediaAction::Play, &snapshot, true),
        Some(PlayerCommand::Start { index: 0 })
    );
    // Switch the mode to shuffle underneath the running line: the very next
    // step goes through the shuffle path (history push plus bag draw).
    set_mode(&mut snapshot, node, PlayMode::Shuffle);
    seed_rng(&mut lines, node, 11);
    assert!(matches!(
        lines.action(node, MediaAction::Next, &snapshot, true),
        Some(PlayerCommand::Start { index: _ })
    ));
    let line = lines.lines.get(&node).expect("line");
    assert_eq!(
        line.shuffle.history.len(),
        1,
        "the step used the shuffle bookkeeping, not a cached mode"
    );
}

#[test]
fn mark_missing_stays_ascending_and_deduplicated_and_unmark_removes() {
    let (snapshot, node) = snapshot_with_tracks(4);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    lines.mark_missing(node, 2);
    lines.mark_missing(node, 0);
    lines.mark_missing(node, 2);
    lines.mark_missing(node, 3);
    assert_eq!(card_of(&lines, &snapshot, node).missing, vec![0, 2, 3]);
    lines.unmark_missing(node, 2);
    assert_eq!(card_of(&lines, &snapshot, node).missing, vec![0, 3]);
    lines.unmark_missing(node, 1);
    assert_eq!(card_of(&lines, &snapshot, node).missing, vec![0, 3]);
}

/// The card projection is the only snapshot field carrying the missing set,
/// so the publish token must move exactly when the set does: the row probe
/// re-observes an unchanged list on every tick and a churning token would
/// rebuild the snapshot for nothing.
#[test]
fn missing_epoch_advances_only_when_the_missing_set_changes() {
    let (snapshot, node) = snapshot_with_tracks(3);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    let start = lines.epoch();

    lines.mark_missing(node, 1);
    assert_ne!(
        lines.epoch(),
        start,
        "a newly missing track must move the token"
    );
    let marked = lines.epoch();
    lines.mark_missing(node, 1);
    assert_eq!(
        lines.epoch(),
        marked,
        "re-marking an already missing index is inert"
    );
    lines.unmark_missing(node, 2);
    assert_eq!(
        lines.epoch(),
        marked,
        "unmarking an index that was not missing is inert"
    );

    lines.unmark_missing(node, 1);
    assert_ne!(
        lines.epoch(),
        marked,
        "a readable track again must move the token"
    );
    let cleared = lines.epoch();
    lines.unmark_missing(node, 1);
    assert_eq!(lines.epoch(), cleared, "a repeated unmark is inert");

    // The poll path only folds engine readings, and a node without a line has
    // no missing state at all: neither may churn the token.
    lines.observe(node, MediaPhase::Playing, 250, Some(1_000), 0);
    assert_eq!(
        lines.epoch(),
        cleared,
        "engine observations must not move the token"
    );
    let bystander = snapshot.nodes[0].id;
    lines.mark_missing(bystander, 0);
    lines.unmark_missing(bystander, 0);
    assert_eq!(
        lines.epoch(),
        cleared,
        "a node without a playback line has no state to change"
    );

    // The engine-refusal path records the held track as missing through the
    // same mutation, so the skip itself arms the next publication.
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    let before_failure = lines.epoch();
    assert_eq!(
        lines.action(node, MediaAction::Play, &snapshot, true),
        Some(PlayerCommand::Start { index: 0 })
    );
    assert_eq!(
        lines.failed(node, &snapshot, MEDIA_FILE_UNREADABLE),
        Some(1),
        "the failed track is skipped"
    );
    assert_ne!(
        lines.epoch(),
        before_failure,
        "a failed open must move the missing token"
    );
}

#[test]
fn cards_cover_lineless_media_nodes_and_skip_non_media_nodes_in_node_order() {
    let (mut snapshot, first, second) = snapshot_with_two_media_nodes();
    node_media_mut(&mut snapshot, second).current = Some(1);
    let mut lines = PlaybackLines::default();
    // Before any sync both media nodes are lineless and project Stopped with
    // the persisted selection; the non-media chain nodes do not appear.
    let cards = lines.cards(&snapshot);
    assert_eq!(cards.len(), 2, "only media nodes produce cards");
    assert!(cards.iter().all(|card| card.phase == MediaPhase::Stopped));
    assert_eq!(
        cards
            .iter()
            .find(|card| card.node == second)
            .expect("second card")
            .current,
        Some(1)
    );
    assert!(
        cards.windows(2).all(|pair| pair[0].node < pair[1].node),
        "cards are ascending by node id"
    );
    // After a sync the started node carries its line's phase while the other
    // stays Stopped.
    lines.sync_graph(&snapshot);
    assert_eq!(
        lines.action(first, MediaAction::Play, &snapshot, true),
        Some(PlayerCommand::Start { index: 0 })
    );
    let cards = lines.cards(&snapshot);
    assert_eq!(
        cards
            .iter()
            .find(|card| card.node == first)
            .expect("first card")
            .phase,
        MediaPhase::Playing
    );
    assert_eq!(
        cards
            .iter()
            .find(|card| card.node == second)
            .expect("second card")
            .phase,
        MediaPhase::Stopped
    );
    // Nodes that stop being media (or vanish from the graph) lose their lines.
    let mut shrunk = snapshot.clone();
    shrunk.nodes.retain(|node_state| node_state.media.is_none());
    lines.sync_graph(&shrunk);
    assert!(lines.runtime().is_empty());
}

#[test]
fn quantized_ms_floors_engine_frames_to_250_ms_steps() {
    assert_eq!(quantized_ms(0, 48_000), 0);
    // Sub-quantum frame counts all floor to zero.
    assert_eq!(quantized_ms(249, 48_000), 0);
    assert_eq!(quantized_ms(250, 48_000), 0);
    assert_eq!(quantized_ms(1_000, 48_000), 0);
    // Quantum boundaries.
    assert_eq!(quantized_ms(11_999, 48_000), 0);
    assert_eq!(quantized_ms(12_000, 48_000), 250);
    assert_eq!(quantized_ms(12_001, 48_000), 250);
    assert_eq!(quantized_ms(23_999, 48_000), 250);
    assert_eq!(quantized_ms(24_000, 48_000), 500);
    assert_eq!(quantized_ms(48_000, 48_000), 1_000);
    assert_eq!(quantized_ms(44_100, 44_100), 1_000);
    // A zero sample rate means no time at all; huge inputs saturate instead
    // of overflowing.
    assert_eq!(quantized_ms(1_000, 0), 0);
    assert_eq!(quantized_ms(u64::MAX, 48_000), u32::MAX);
}

#[test]
fn hold_pauses_a_playing_line_and_leaves_everything_else_alone() {
    let (snapshot, node) = snapshot_with_tracks(3);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    lines.action(node, MediaAction::Play, &snapshot, true);
    lines.observe(node, MediaPhase::Playing, 500, Some(1_000), 2);

    // The engine went away mid-track: the line reads Paused while the held
    // track, the position, the length and the underrun count all stay put.
    lines.hold(node);
    let card = card_of(&lines, &snapshot, node);
    assert_eq!(card.phase, MediaPhase::Paused);
    assert_eq!(card.current, Some(0));
    let reading = reading_of(&lines, node);
    assert_eq!(reading.phase, MediaPhase::Paused);
    assert_eq!(reading.position_ms, 500);
    assert_eq!(reading.duration_ms, Some(1_000));
    assert_eq!(reading.underruns, 2);
    assert_eq!(reading.error, None);
    // Holding an already held line changes nothing further.
    lines.hold(node);
    assert_eq!(card_of(&lines, &snapshot, node).phase, MediaPhase::Paused);

    // A stopped line is inert.
    let (snapshot, node) = snapshot_with_tracks(2);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    lines.hold(node);
    assert_eq!(card_of(&lines, &snapshot, node).phase, MediaPhase::Stopped);

    // A failed line keeps its failure story: the hold must not clear it.
    let (snapshot, node) = snapshot_with_tracks(2);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    lines.fail(node, MEDIA_AUDIO_NOT_RUNNING);
    lines.hold(node);
    let reading = reading_of(&lines, node);
    assert_eq!(reading.phase, MediaPhase::Failed);
    assert_eq!(reading.error, Some(MEDIA_AUDIO_NOT_RUNNING));

    // A node without a line does not panic.
    let bystander = snapshot.nodes[0].id;
    lines.hold(bystander);
}

#[test]
fn media_error_maps_each_variant_to_its_catalog_key() {
    use moiren_media::MediaError;
    for error in [MediaError::NotFound, MediaError::Io, MediaError::Corrupt] {
        assert_eq!(
            crate::service::fault_causes::media_error(&error),
            MEDIA_FILE_UNREADABLE,
            "{error:?}"
        );
    }
    for error in [MediaError::Unsupported, MediaError::Rate] {
        assert_eq!(
            crate::service::fault_causes::media_error(&error),
            MEDIA_FORMAT_UNSUPPORTED,
            "{error:?}"
        );
    }
}

#[test]
fn selection_tracks_the_playing_track_and_falls_back_to_the_selection() {
    let (snapshot, node) = snapshot_with_tracks(3);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    assert_eq!(lines.selection(node), None);
    lines.action(node, MediaAction::Play, &snapshot, true);
    assert_eq!(lines.selection(node), Some(0));
    lines.action(node, MediaAction::Next, &snapshot, true);
    assert_eq!(lines.selection(node), Some(1));
    lines.finished(node, &snapshot);
    assert_eq!(lines.selection(node), Some(2));
    lines.finished(node, &snapshot);
    assert_eq!(
        lines.selection(node),
        Some(2),
        "stopping keeps the last track selected"
    );
}

#[test]
fn runtime_matches_agrees_with_runtime_without_allocating() {
    let (snapshot, node) = snapshot_with_tracks(2);
    let mut lines = PlaybackLines::default();
    lines.sync_graph(&snapshot);
    let published = lines.runtime();
    assert!(lines.runtime_matches(&published));
    assert!(!lines.runtime_matches(&[]));

    let mut modified = published.clone();
    modified[0].position_ms += 250;
    assert!(!lines.runtime_matches(&modified));

    let mut modified = published.clone();
    modified[0].underruns += 1;
    assert!(!lines.runtime_matches(&modified));

    let mut modified = published;
    modified[0].error = Some(MEDIA_FILE_UNREADABLE);
    assert!(!lines.runtime_matches(&modified));

    lines.action(node, MediaAction::Play, &snapshot, true);
    assert!(lines.runtime_matches(&lines.runtime()));
}
