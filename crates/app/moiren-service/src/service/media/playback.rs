//! Per-node playback lines for media playlist nodes: the control-side state
//! machine that turns user transport actions into engine commands. Pure
//! bookkeeping over owned data — commands are only produced here, the engine
//! wiring executes them; no threads, no I/O, no engine contact.
//!
//! The identity of the playing track is its *path*, never its index: list
//! edits move indexes around while audio keeps sounding, so the highlight is
//! resolved against the active list at paint time and disappears honestly
//! when the track leaves it. The play mode is read from the graph state on
//! every use instead of being cached, so a mode edit takes effect on the very
//! next step.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use moiren_core::graph::NodeId;

use crate::service::GraphSnapshot;
use crate::service::fault_causes::{MEDIA_AUDIO_NOT_RUNNING, MEDIA_FILE_UNREADABLE};

use super::{
    Direction, MediaAction, MediaCard, MediaPhase, MediaSnapshot, MediaState, ShuffleRng,
    ShuffleState, Track, advance_on_finish, same_track_path, step,
};

/// A command this state machine hands to the engine wiring layer; produced
/// here, executed elsewhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayerCommand {
    /// Load the track from the top and play it.
    Start {
        index: usize,
    },
    /// Load the track and hold it paused (switching tracks while paused).
    LoadPaused {
        index: usize,
    },
    Pause,
    Resume,
    /// Jump the loaded track; the engine drops it when a load, a stop or an
    /// owner swap owns the ring.
    Seek {
        position_ms: u32,
    },
}

/// Position/length readings are quantized to this many milliseconds so a
/// running playback does not publish a new app snapshot on every poll.
const MS_QUANTUM: u64 = 250;

/// One media node's playback line: phase, the playing track's identity, the
/// selection, the observed missing set, the shuffle bookkeeping and the slow
/// engine readings.
#[derive(Debug)]
struct PlaybackLine {
    phase: MediaPhase,
    /// Path of the track the line holds (sounding or held paused). `Some`
    /// exactly while the line claims a track; the card resolves it against
    /// the current active list, so it may highlight nothing.
    playing_path: Option<PathBuf>,
    /// Index the line considers current: the playing track's last known
    /// position while it holds a track, otherwise the selected track. This
    /// is the value persisted back into `MediaState.current`.
    current: Option<usize>,
    /// Active-list indexes whose file failed to open, ascending, deduped.
    missing: Vec<usize>,
    shuffle: ShuffleState,
    rng: ShuffleRng,
    position_ms: u32,
    duration_ms: Option<u32>,
    underruns: u64,
    error: Option<&'static str>,
}

impl Default for PlaybackLine {
    fn default() -> Self {
        Self {
            phase: MediaPhase::Stopped,
            playing_path: None,
            current: None,
            missing: Vec::new(),
            shuffle: ShuffleState::default(),
            // Each line shuffles independently; tests overwrite this with a
            // seeded generator through this module's test child.
            rng: ShuffleRng::from_entropy(),
            position_ms: 0,
            duration_ms: None,
            underruns: 0,
            error: None,
        }
    }
}

/// The playback lines of all media nodes in the graph, keyed by node id.
/// Lives in the service context; the wiring calls [`Self::sync_graph`] after
/// graph changes and feeds observations from the engine session.
#[derive(Debug, Default)]
pub struct PlaybackLines {
    lines: BTreeMap<NodeId, PlaybackLine>,
    /// Publish token: bumped only when an observed missing set really changes
    /// ([`Self::mark_missing`] inserts an index, [`Self::unmark_missing`]
    /// removes one). The set rides the card projection only — [`Self::runtime`]
    /// carries no missing field — so without this token the service loop would
    /// swallow a row warning that appears while nothing else publishes.
    epoch: u64,
}

impl PlaybackLines {
    /// Align the line set with the graph: drop lines of nodes that vanished
    /// or stopped being media nodes, create lines for new media nodes. Idle
    /// lines follow the persisted selection (`MediaState.current`, which the
    /// editing layer resets on list switches); a line holding a track keeps
    /// its own identity — only the stored index is refreshed so the finish
    /// fallback stays accurate after moves. The play mode is never stored
    /// here; it is read from the state on every use.
    pub fn sync_graph(&mut self, graph: &GraphSnapshot) {
        let mut present = BTreeSet::new();
        for node_state in &graph.nodes {
            let Some(media) = node_state.media.as_ref() else {
                continue;
            };
            let line = self.lines.entry(node_state.id).or_default();
            if let Some(path) = line.playing_path.as_ref() {
                let index = media
                    .active()
                    .and_then(|list| resolve_path(path, &list.tracks));
                if let Some(index) = index {
                    line.current = Some(index);
                }
            } else {
                line.current = media.current;
            }
            present.insert(node_state.id);
        }
        self.lines.retain(|id, _| present.contains(id));
    }

    /// Card projection: one card per media node of the graph, in node id
    /// order. Nodes without a line project as `Stopped` with the persisted
    /// selection.
    pub fn cards(&self, graph: &GraphSnapshot) -> Vec<MediaCard> {
        let mut cards = Vec::new();
        for node_state in &graph.nodes {
            let Some(media) = node_state.media.as_ref() else {
                continue;
            };
            let tracks = active_tracks(media);
            let (phase, current, missing) = match self.lines.get(&node_state.id) {
                Some(line) => {
                    // While the line holds a track the highlight follows its
                    // path through the current list — and honestly vanishes
                    // when that track is gone. Idle lines fall back to the
                    // selection.
                    let current = match line.playing_path.as_ref() {
                        Some(path) => resolve_path(path, tracks),
                        None => line.current,
                    };
                    let missing = line
                        .missing
                        .iter()
                        .copied()
                        .filter(|index| *index < tracks.len())
                        .collect();
                    (line.phase, current, missing)
                }
                None => (MediaPhase::Stopped, media.current, Vec::new()),
            };
            cards.push(MediaCard {
                node: node_state.id,
                phase,
                current,
                missing,
                // The analysis is attached by the publisher from the service
                // context's cache; the line state machine knows nothing of it.
                analysis: None,
            });
        }
        cards
    }

    /// Slow runtime readings of every line, in node id order.
    pub fn runtime(&self) -> Vec<MediaSnapshot> {
        self.lines
            .iter()
            .map(|(&node, line)| MediaSnapshot {
                node,
                phase: line.phase,
                current: line.current,
                position_ms: line.position_ms,
                duration_ms: line.duration_ms,
                underruns: line.underruns,
                error: line.error,
            })
            .collect()
    }

    /// Allocation-free equality check against the last published runtime view.
    pub fn runtime_matches(&self, published: &[MediaSnapshot]) -> bool {
        self.lines.len() == published.len()
            && self
                .lines
                .iter()
                .zip(published)
                .all(|((&node, line), snap)| {
                    snap.node == node
                        && snap.phase == line.phase
                        && snap.current == line.current
                        && snap.position_ms == line.position_ms
                        && snap.duration_ms == line.duration_ms
                        && snap.underruns == line.underruns
                        && snap.error == line.error
                })
    }

    /// One user transport action: move the line and return the command the
    /// wiring must execute; `None` means there is nothing for the engine to
    /// do. Any action that needs the engine fails the line with
    /// `MEDIA_AUDIO_NOT_RUNNING` while `audio_running == false`.
    pub fn action(
        &mut self,
        node: NodeId,
        action: MediaAction,
        graph: &GraphSnapshot,
        audio_running: bool,
    ) -> Option<PlayerCommand> {
        // A toggle resolves against the line's phase before the mutable line
        // borrow is taken, so it can reuse the play/pause paths verbatim.
        let action = match action {
            MediaAction::Toggle => {
                let phase = self
                    .lines
                    .get(&node)
                    .map_or(MediaPhase::Stopped, |line| line.phase);
                match phase {
                    MediaPhase::Playing => MediaAction::Pause,
                    _ => MediaAction::Play,
                }
            }
            other => other,
        };
        let media = media_of(graph, node)?;
        let line = self.lines.entry(node).or_default();
        match action {
            MediaAction::Play => match line.phase {
                MediaPhase::Playing => None,
                MediaPhase::Paused => {
                    if !audio_running {
                        fail_line(line, MEDIA_AUDIO_NOT_RUNNING);
                        return None;
                    }
                    line.phase = MediaPhase::Playing;
                    Some(PlayerCommand::Resume)
                }
                MediaPhase::Stopped | MediaPhase::Failed => {
                    start_playing(line, media, audio_running)
                        .map(|index| PlayerCommand::Start { index })
                }
            },
            MediaAction::Pause => {
                if line.phase != MediaPhase::Playing {
                    return None;
                }
                if !audio_running {
                    fail_line(line, MEDIA_AUDIO_NOT_RUNNING);
                    return None;
                }
                line.phase = MediaPhase::Paused;
                Some(PlayerCommand::Pause)
            }
            // Toggle was resolved above; Play and Pause are exhaustive there.
            MediaAction::Toggle => None,
            MediaAction::Prev => step_line(line, media, Direction::Backward, audio_running),
            MediaAction::Next => step_line(line, media, Direction::Forward, audio_running),
            MediaAction::Select(index) => {
                let tracks = active_tracks(media);
                if index >= tracks.len() {
                    return None;
                }
                if line.missing.contains(&index) {
                    fail_line(line, MEDIA_FILE_UNREADABLE);
                    return None;
                }
                match line.phase {
                    MediaPhase::Playing => {
                        if !audio_running {
                            fail_line(line, MEDIA_AUDIO_NOT_RUNNING);
                            return None;
                        }
                        let path = tracks[index].path.clone();
                        begin_track(line, index, &path);
                        Some(PlayerCommand::Start { index })
                    }
                    MediaPhase::Paused => {
                        if !audio_running {
                            fail_line(line, MEDIA_AUDIO_NOT_RUNNING);
                            return None;
                        }
                        let path = tracks[index].path.clone();
                        begin_paused_track(line, index, &path);
                        Some(PlayerCommand::LoadPaused { index })
                    }
                    MediaPhase::Stopped | MediaPhase::Failed => {
                        line.current = Some(index);
                        None
                    }
                }
            }
            // A seek only names a position inside the track the line holds:
            // from Stopped or Failed nothing is loaded, so it is a silent
            // no-op — it must not start playback for the user. While a track
            // is held the target is clamped to the known length, the reported
            // position moves to it right away (the engine reads the target
            // from the call on and later observations confirm it), and the
            // phase is kept.
            MediaAction::Seek { position_ms } => match line.phase {
                MediaPhase::Stopped | MediaPhase::Failed => None,
                MediaPhase::Playing | MediaPhase::Paused => {
                    if !audio_running {
                        fail_line(line, MEDIA_AUDIO_NOT_RUNNING);
                        return None;
                    }
                    let target = line
                        .duration_ms
                        .map_or(position_ms, |duration| position_ms.min(duration));
                    line.position_ms = target;
                    Some(PlayerCommand::Seek {
                        position_ms: target,
                    })
                }
            },
        }
    }

    /// The engine reported that the node's current track finished (the wiring
    /// sees `Finished` in the session state). Only a playing line continues;
    /// the sequencer picks the successor, and a list with nothing left to
    /// play stops the line.
    pub fn finished(&mut self, node: NodeId, graph: &GraphSnapshot) -> Option<PlayerCommand> {
        let media = media_of(graph, node)?;
        let line = self.lines.get_mut(&node)?;
        if line.phase != MediaPhase::Playing {
            return None;
        }
        let tracks = active_tracks(media);
        let len = tracks.len();
        // The finished track is identified by path. If it left the list, its
        // successor now sits at the old index, so stepping from one before it
        // continues with what followed it; a vanished tail has no successor.
        let from = match line
            .playing_path
            .as_ref()
            .and_then(|path| resolve_path(path, tracks))
        {
            Some(index) => Some(index),
            None => match line.current {
                Some(index) if index < len => (index > 0).then_some(index - 1),
                Some(_) => {
                    stop_line(line);
                    return None;
                }
                None => None,
            },
        };
        let next = advance_on_finish(
            media.mode,
            from,
            len,
            &mut line.shuffle,
            &line.missing,
            &mut line.rng,
        );
        let Some(index) = next else {
            stop_line(line);
            return None;
        };
        let path = tracks[index].path.clone();
        begin_track(line, index, &path);
        Some(PlayerCommand::Start { index })
    }

    /// The engine could not open or decode the track the line holds (the
    /// wiring sees `Failed` in the session state). The track is marked
    /// missing for the row warning, and a playing line continues with the
    /// successor as if the track had finished: a broken file is skipped, it
    /// does not stop the list. With nothing to continue to — or when nothing
    /// was playing — the line fails with `cause` and the story stays until
    /// the next transport action replaces it. Returns the index of the
    /// track to load and play next, if any.
    pub fn failed(
        &mut self,
        node: NodeId,
        graph: &GraphSnapshot,
        cause: &'static str,
    ) -> Option<usize> {
        let media = media_of(graph, node)?;
        let tracks = active_tracks(media);
        let len = tracks.len();
        let held = self
            .lines
            .get(&node)
            .and_then(|line| line.playing_path.as_deref())
            .and_then(|path| resolve_path(path, tracks));
        if let Some(index) = held {
            self.mark_missing(node, index);
        }
        let line = self.lines.get_mut(&node)?;
        if line.phase != MediaPhase::Playing {
            fail_line(line, cause);
            return None;
        }
        let from = match held {
            Some(index) => Some(index),
            // The failed track left the list while it loaded: its successor
            // now sits at the old index. A vanished tail has nothing left.
            None => match line.current {
                Some(index) if index < len => index.checked_sub(1),
                _ => {
                    fail_line(line, cause);
                    return None;
                }
            },
        };
        let next = advance_on_finish(
            media.mode,
            from,
            len,
            &mut line.shuffle,
            &line.missing,
            &mut line.rng,
        );
        let Some(index) = next else {
            fail_line(line, cause);
            return None;
        };
        let path = tracks[index].path.clone();
        begin_track(line, index, &path);
        Some(index)
    }

    /// Content token of the observed missing sets: advances exactly when a
    /// mark or unmark really changes a line's set, never on the poll paths
    /// that re-observe an unchanged playlist.
    pub(crate) fn epoch(&self) -> u64 {
        self.epoch
    }

    /// The wiring observed that this track's file is missing or unreadable.
    pub fn mark_missing(&mut self, node: NodeId, index: usize) {
        let Some(line) = self.lines.get_mut(&node) else {
            return;
        };
        let position = match line.missing.binary_search(&index) {
            Ok(_) => return,
            Err(position) => position,
        };
        line.missing.insert(position, index);
        self.epoch = self.epoch.wrapping_add(1);
    }

    /// The wiring observed that this track's file is readable again.
    pub fn unmark_missing(&mut self, node: NodeId, index: usize) {
        let Some(line) = self.lines.get_mut(&node) else {
            return;
        };
        let before = line.missing.len();
        line.missing.retain(|missing| *missing != index);
        if line.missing.len() != before {
            self.epoch = self.epoch.wrapping_add(1);
        }
    }

    /// The wiring fed this tick's engine readings (phase, position, length,
    /// underruns). A `Stopped` reading while the line still holds a track
    /// means the engine session is gone: the line returns to `Stopped` and
    /// keeps the selection on the last track.
    pub fn observe(
        &mut self,
        node: NodeId,
        phase: MediaPhase,
        position_ms: u32,
        duration_ms: Option<u32>,
        underruns: u64,
    ) {
        let Some(line) = self.lines.get_mut(&node) else {
            return;
        };
        line.position_ms = position_ms;
        line.duration_ms = duration_ms;
        line.underruns = underruns;
        match phase {
            MediaPhase::Playing | MediaPhase::Paused => {
                // The engine is live with this node, so any earlier failure
                // story is stale.
                line.phase = phase;
                line.error = None;
            }
            MediaPhase::Failed => line.phase = MediaPhase::Failed,
            MediaPhase::Stopped => {
                if line.playing_path.is_some() {
                    stop_line(line);
                }
            }
        }
    }

    /// The line's current phase; `None` for a node that has no line yet.
    pub fn phase(&self, node: NodeId) -> Option<MediaPhase> {
        self.lines.get(&node).map(|line| line.phase)
    }

    /// The wiring reported an open/decode failure: fail the line with the
    /// catalog cause. The held track stays the line's identity, so the card
    /// keeps highlighting what failed. The story lasts until the next
    /// transport action or a live reading replaces it: the wiring must not
    /// fold the idle session that follows into `Stopped`. A track the engine
    /// refused goes through [`Self::failed`] instead, which skips it.
    pub fn fail(&mut self, node: NodeId, cause: &'static str) {
        let Some(line) = self.lines.get_mut(&node) else {
            return;
        };
        fail_line(line, cause);
    }

    /// The engine cannot sound for a while (its owner is being replaced,
    /// its endpoint swapped): a playing line is held paused on its last
    /// reading. The held track, the readings and any failure story stay as
    /// they are; the first live reading after the rebind moves the line on.
    pub fn hold(&mut self, node: NodeId) {
        if let Some(line) = self.lines.get_mut(&node)
            && line.phase == MediaPhase::Playing
        {
            line.phase = MediaPhase::Paused;
        }
    }

    /// The value to persist into `MediaState.current` after an action or an
    /// observation: the playing track's last known index, or the selection.
    pub fn selection(&self, node: NodeId) -> Option<usize> {
        self.lines.get(&node).and_then(|line| line.current)
    }
}

/// Prev/Next: the sequencer picks the neighbor (skipping missing tracks),
/// then the phase decides what to do with it — restart while playing, load
/// paused while paused, and only move the selection otherwise.
fn step_line(
    line: &mut PlaybackLine,
    media: &MediaState,
    direction: Direction,
    audio_running: bool,
) -> Option<PlayerCommand> {
    // Stepping while a track is held needs the engine; from Stopped or Failed
    // it only moves the selection and must not disturb the line.
    if matches!(line.phase, MediaPhase::Playing | MediaPhase::Paused) && !audio_running {
        fail_line(line, MEDIA_AUDIO_NOT_RUNNING);
        return None;
    }
    let tracks = active_tracks(media);
    let next = step(
        media.mode,
        line.current,
        tracks.len(),
        direction,
        &mut line.shuffle,
        &line.missing,
        &mut line.rng,
    );
    let index = next?;
    match line.phase {
        MediaPhase::Playing => {
            let path = tracks[index].path.clone();
            begin_track(line, index, &path);
            Some(PlayerCommand::Start { index })
        }
        MediaPhase::Paused => {
            let path = tracks[index].path.clone();
            begin_paused_track(line, index, &path);
            Some(PlayerCommand::LoadPaused { index })
        }
        MediaPhase::Stopped | MediaPhase::Failed => {
            line.current = Some(index);
            None
        }
    }
}

/// The media state of `node`, or `None` when the node is not in the graph or
/// does not carry media state.
fn media_of(graph: &GraphSnapshot, node: NodeId) -> Option<&MediaState> {
    graph.node(node)?.media.as_ref()
}

fn active_tracks(media: &MediaState) -> &[Track] {
    media
        .active()
        .map_or(&[][..], |list| list.tracks.as_slice())
}

/// Position of `path` in `tracks` by the case-insensitive track identity.
fn resolve_path(path: &Path, tracks: &[Track]) -> Option<usize> {
    tracks
        .iter()
        .position(|track| same_track_path(&track.path, path))
}

/// Start playing `index` from the top: fresh identity, cleared failure story,
/// readings reset until the engine reports the new track.
fn begin_track(line: &mut PlaybackLine, index: usize, path: &Path) {
    line.phase = MediaPhase::Playing;
    line.playing_path = Some(path.to_path_buf());
    line.current = Some(index);
    line.error = None;
    line.position_ms = 0;
    line.duration_ms = None;
}

/// Same, but holding the new track paused (switching tracks while paused).
fn begin_paused_track(line: &mut PlaybackLine, index: usize, path: &Path) {
    begin_track(line, index, path);
    line.phase = MediaPhase::Paused;
}

/// Return the line to `Stopped`: nothing held, failure story closed,
/// readings reset; the selection stays on the last track.
fn stop_line(line: &mut PlaybackLine) {
    line.phase = MediaPhase::Stopped;
    line.playing_path = None;
    line.error = None;
    line.position_ms = 0;
    line.duration_ms = None;
}

fn fail_line(line: &mut PlaybackLine, cause: &'static str) {
    line.phase = MediaPhase::Failed;
    line.error = Some(cause);
}

/// Play from `Stopped`/`Failed`: the target is the selected track when it is
/// in range and readable, otherwise the sequencer's first playable track. An
/// empty list is a silent no-op; an unreadable selection or a list with
/// nothing playable fails the line with the file cause; no running audio
/// fails it with the audio cause.
fn start_playing(
    line: &mut PlaybackLine,
    media: &MediaState,
    audio_running: bool,
) -> Option<usize> {
    let tracks = active_tracks(media);
    let len = tracks.len();
    if len == 0 {
        return None;
    }
    let target = match line.current {
        Some(index) if index < len => {
            if line.missing.contains(&index) {
                fail_line(line, MEDIA_FILE_UNREADABLE);
                return None;
            }
            Some(index)
        }
        _ => step(
            media.mode,
            None,
            len,
            Direction::Forward,
            &mut line.shuffle,
            &line.missing,
            &mut line.rng,
        ),
    };
    let Some(index) = target else {
        // Nothing playable at all (every track missing).
        fail_line(line, MEDIA_FILE_UNREADABLE);
        return None;
    };
    if !audio_running {
        fail_line(line, MEDIA_AUDIO_NOT_RUNNING);
        return None;
    }
    let path = tracks[index].path.clone();
    begin_track(line, index, &path);
    Some(index)
}

/// Engine frame count to milliseconds, floored to the 250 ms reporting
/// quantum (`sample_rate == 0` counts as no time at all). The `u128`
/// intermediate makes `u64` frames times 1000 overflow-proof.
pub fn quantized_ms(frames: u64, sample_rate: u32) -> u32 {
    if sample_rate == 0 {
        return 0;
    }
    let ms = (u128::from(frames) * 1000 / u128::from(sample_rate)) as u64;
    let quantized = ms / MS_QUANTUM * MS_QUANTUM;
    u32::try_from(quantized).unwrap_or(u32::MAX)
}

#[cfg(test)]
#[path = "playback_tests.rs"]
mod tests;
