//! Managed playback lines: a transport request becomes a
//! [`PlaybackSession`] bound to the running owner's media endpoint, and the
//! poll phase folds the worker's statuses back into the context-side media
//! lines. One session per media playlist node at most; the session is
//! spawned here and dropped on the cleanup lane (`dispose_playback`),
//! mirroring the recording lifecycle. Owner swaps are not handled here — a
//! session whose endpoint generation died stalls honestly (frozen position)
//! until the rebind wiring takes over.

use super::*;
use crate::service::{
    MediaAction, MediaPhase, PlayMode, PlayerCommand, missing_indexes, quantized_ms,
};

use moiren_engine::media::{PlaybackSession, PlaybackState};

/// One live playback session: the worker plus the cleanup slot reserved for
/// its eventual drop, mirroring how the recording lifecycle reserves before
/// it opens a host, so disposal never needs additional storage.
pub(super) struct OwnedPlayback {
    pub(super) session: PlaybackSession,
    cleanup: DeferredPermit,
    sample_rate: u32,
    /// Single-track loop switch last synced to the engine.
    loop_current: bool,
    /// The load the worker has not finished opening, by id. Until the status
    /// names it the readings still describe the previous track — including a
    /// `Finished`/`Failed` verdict that was already answered — and while it
    /// reports `switching` nothing sounds yet.
    loading: Option<u64>,
}

/// The same media node is probed at most once per interval, one node per
/// tick, so a large playlist never costs the service loop more than one
/// existence check per round.
const PROBE_INTERVAL: Duration = Duration::from_secs(2);

/// Round-robin state of the missing-file probe: where the rotation stands
/// and when each node was last probed.
#[derive(Default)]
pub(super) struct MissingProbe {
    cursor: usize,
    last: BTreeMap<NodeId, Instant>,
}
impl MissingProbe {
    /// The node whose track files this tick should probe, if any: the next
    /// media node in rotation, provided it was not probed too recently.
    /// Timing entries of vanished nodes are pruned here.
    fn due(&mut self, nodes: &[NodeId]) -> Option<NodeId> {
        if nodes.is_empty() {
            self.cursor = 0;
            self.last.clear();
            return None;
        }
        self.last.retain(|node, _| nodes.contains(node));
        let node = nodes[self.cursor % nodes.len()];
        self.cursor = self.cursor.wrapping_add(1);
        let now = Instant::now();
        if self
            .last
            .get(&node)
            .is_some_and(|at| now.duration_since(*at) < PROBE_INTERVAL)
        {
            return None;
        }
        self.last.insert(node, now);
        Some(node)
    }
}

impl ManagedDriver {
    /// One user transport gesture: the state machine decides, the command
    /// executes against the node's session. `audio_running` mirrors the
    /// recording start guards: a command that needs the engine is refused
    /// upstream unless this service owns a running audio session.
    pub(super) fn media_transport(
        &mut self,
        c: &mut ServiceContext,
        node: NodeId,
        action: MediaAction,
    ) {
        let audio_running = self.owner.is_some() && c.core.phase() == SessionPhase::Running;
        let command = c
            .media_playback
            .action(node, action, c.graph.snapshot_ref(), audio_running);
        match command {
            Some(PlayerCommand::Start { index }) => self.start_playback(c, node, index, true),
            Some(PlayerCommand::LoadPaused { index }) => self.start_playback(c, node, index, false),
            Some(PlayerCommand::Pause) => {
                if let Some(owned) = self.playback_sessions.get_mut(&node) {
                    owned.session.pause();
                }
            }
            Some(PlayerCommand::Resume) => {
                if let Some(owned) = self.playback_sessions.get_mut(&node) {
                    owned.session.play();
                }
            }
            // The state machine moved the selection (or the action was a
            // no-op): nothing for the engine to do.
            None => {}
        }
        c.graph
            .checkpoint_media_current(node, c.media_playback.selection(node));
    }

    /// Load `index` of the node's active list into the node's session,
    /// spawning the session on this owner's media endpoint when none exists
    /// yet. Every refusal lands on the line as a fault cause; the concrete
    /// reason goes to the service log.
    fn start_playback(
        &mut self,
        c: &mut ServiceContext,
        node: NodeId,
        index: usize,
        autoplay: bool,
    ) {
        let Some(path) = c
            .graph
            .snapshot_ref()
            .node(node)
            .and_then(|state| state.media.as_ref())
            .and_then(|media| media.active())
            .and_then(|list| list.tracks.get(index))
            .map(|track| track.path.clone())
        else {
            // Not a media node, node gone, or the index left the list: the
            // line asked for something that no longer exists.
            c.media_playback
                .fail(node, fault_causes::MEDIA_PLAYER_UNAVAILABLE);
            return;
        };
        // A live session just takes the new track; the endpoint claim it
        // holds stays exclusive for this endpoint generation. The line owns
        // the loaded track's identity (`playing_path`), so none is kept here.
        if let Some(owned) = self.playback_sessions.get_mut(&node) {
            owned.loading = Some(owned.session.load(path, autoplay));
            c.media_playback.unmark_missing(node, index);
            return;
        }
        let Some(owner) = self.owner.as_ref() else {
            // D2's action already guards most of this; a race with a
            // concurrent stop still lands here.
            c.media_playback
                .fail(node, fault_causes::MEDIA_AUDIO_NOT_RUNNING);
            return;
        };
        if c.core.phase() != SessionPhase::Running {
            c.media_playback
                .fail(node, fault_causes::MEDIA_AUDIO_NOT_RUNNING);
            return;
        }
        let Ok(cleanup) = c.try_reserve_cleanup() else {
            c.media_playback
                .fail(node, fault_causes::MEDIA_PLAYER_UNAVAILABLE);
            return;
        };
        let feed = match owner.observer.media_feed(node) {
            Ok(handle) => match handle.claim_feed() {
                Ok(feed) => feed,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    // Claimed for this endpoint generation (or a session is
                    // mid-spawn): retrying on a later tick changes nothing
                    // until the endpoint is replaced, so keep the phase.
                    log::warn!(
                        target: "moiren::media",
                        "media feed already claimed: node={node:?}"
                    );
                    return;
                }
                Err(error) => {
                    log::warn!(
                        target: "moiren::media",
                        "media feed not claimable: node={node:?} error={error}"
                    );
                    c.media_playback
                        .fail(node, fault_causes::MEDIA_PLAYER_UNAVAILABLE);
                    return;
                }
            },
            Err(error) => {
                log::warn!(
                    target: "moiren::media",
                    "media feed unavailable: node={node:?} error={error}"
                );
                c.media_playback
                    .fail(node, fault_causes::MEDIA_PLAYER_UNAVAILABLE);
                return;
            }
        };
        let sample_rate = owner.audio_settings.processing.sample_rate;
        let session = match PlaybackSession::spawn(feed, sample_rate) {
            Ok(session) => session,
            Err(error) => {
                log::warn!(
                    target: "moiren::media",
                    "playback session spawn failed: node={node:?} error={error}"
                );
                c.media_playback
                    .fail(node, fault_causes::MEDIA_PLAYER_UNAVAILABLE);
                return;
            }
        };
        let loop_current = c
            .graph
            .snapshot_ref()
            .node(node)
            .and_then(|state| state.media.as_ref())
            .is_some_and(|media| media.mode == PlayMode::SingleLoop);
        session.set_loop_current(loop_current);
        let loading = session.load(path, autoplay);
        self.playback_sessions.insert(
            node,
            OwnedPlayback {
                session,
                cleanup,
                sample_rate,
                loop_current,
                loading: Some(loading),
            },
        );
    }

    /// Fold the sessions into the media lines and retire dead ones. Runs
    /// every poll; `status()` is a mutex-guarded clone of a small struct,
    /// and there is one session per media node at most.
    pub(super) fn poll_playback(&mut self, c: &mut ServiceContext) {
        c.media_playback.sync_graph(c.graph.snapshot_ref());
        self.poll_missing_tracks(c);
        // A session whose node left the graph (or stopped being a media
        // node) has nothing left to feed; `sync_graph` already dropped its
        // line.
        let mut retired = Vec::new();
        for node in self.playback_sessions.keys() {
            if c.graph
                .snapshot_ref()
                .node(*node)
                .is_none_or(|state| state.media.is_none())
            {
                retired.push(*node);
            }
        }
        for node in retired {
            if let Some(owned) = self.playback_sessions.remove(&node) {
                self.dispose_playback(c, owned);
            }
        }
        // Status fold. A finished or failed track's successor restart re-enters
        // the session map through `start_playback`, so it runs after the loop.
        let mut restarts = Vec::new();
        let mut exited = Vec::new();
        for (node, owned) in &mut self.playback_sessions {
            if owned.session.is_closed() {
                exited.push(*node);
                continue;
            }
            let status = owned.session.status();
            // Until the status names the load that was issued, it still
            // describes the previous track — including a verdict that was
            // already answered with that load — and a switching worker has
            // nothing to report about the new one yet.
            if let Some(loading) = owned.loading {
                if status.load_id < loading || status.switching {
                    continue;
                }
                owned.loading = None;
            }
            // A mode edit applies from the next status read on, without a
            // rebuild and without touching playback.
            let mode_loop = c
                .graph
                .snapshot_ref()
                .node(*node)
                .and_then(|state| state.media.as_ref())
                .map(|media| media.mode == PlayMode::SingleLoop);
            if let Some(loop_current) = mode_loop
                && loop_current != owned.loop_current
            {
                owned.session.set_loop_current(loop_current);
                owned.loop_current = loop_current;
            }
            match status.state {
                PlaybackState::Playing | PlaybackState::Paused => {
                    let phase = if status.state == PlaybackState::Playing {
                        MediaPhase::Playing
                    } else {
                        MediaPhase::Paused
                    };
                    c.media_playback.observe(
                        *node,
                        phase,
                        quantized_ms(status.position_frames, owned.sample_rate),
                        status
                            .total_frames
                            .map(|frames| quantized_ms(frames, owned.sample_rate)),
                        status.underruns,
                    );
                }
                PlaybackState::Idle => {
                    // A failed open or decode parks the session; the line
                    // keeps that failure story until the next transport
                    // action, so the idle reading that follows is not a stop.
                    if c.media_playback.phase(*node) != Some(MediaPhase::Failed) {
                        c.media_playback.observe(
                            *node,
                            MediaPhase::Stopped,
                            0,
                            None,
                            status.underruns,
                        );
                    }
                }
                PlaybackState::Finished => {
                    match c.media_playback.finished(*node, c.graph.snapshot_ref()) {
                        Some(PlayerCommand::Start { index }) => restarts.push((*node, index)),
                        // Nothing left to play; the state machine already
                        // returned the line to Stopped.
                        _ => owned.session.stop(),
                    }
                }
                PlaybackState::Failed => {
                    let cause = status
                        .error
                        .as_ref()
                        .map(fault_causes::media_error)
                        .unwrap_or(fault_causes::MEDIA_FILE_UNREADABLE);
                    log::warn!(
                        target: "moiren::media",
                        "media playback failed: node={node:?} error={:?}",
                        status.error
                    );
                    // A broken file is skipped while the line is playing;
                    // with nothing to continue to the line fails and keeps
                    // that story across the idle readings that follow.
                    if let Some(index) =
                        c.media_playback
                            .failed(*node, c.graph.snapshot_ref(), cause)
                    {
                        restarts.push((*node, index));
                    } else {
                        owned.session.stop();
                    }
                }
            }
        }
        // A worker that exited (the pipeline panicked on the track it was
        // serving) serves no further command. The track takes the same
        // skip-or-fail path as a decode error, and the next load spawns a
        // fresh session.
        for node in exited {
            let Some(owned) = self.playback_sessions.remove(&node) else {
                continue;
            };
            log::warn!(target: "moiren::media", "media worker exited: node={node:?}");
            if let Some(index) = c.media_playback.failed(
                node,
                c.graph.snapshot_ref(),
                fault_causes::MEDIA_FILE_UNREADABLE,
            ) {
                restarts.push((node, index));
            }
            self.dispose_playback(c, owned);
        }
        for (node, index) in restarts {
            self.start_playback(c, node, index, true);
        }
        // The cursor checkpoint rides every poll like the engine read
        // observations do; it writes only on an actual move.
        let media_nodes: Vec<NodeId> = c
            .graph
            .snapshot_ref()
            .nodes
            .iter()
            .filter(|state| state.media.is_some())
            .map(|state| state.id)
            .collect();
        for node in media_nodes {
            c.graph
                .checkpoint_media_current(node, c.media_playback.selection(node));
        }
    }

    /// One round-robin existence probe per tick: missing tracks are observed
    /// facts (`PlaybackLines.missing`, never persisted), so the wiring keeps
    /// re-checking the files at a slow fixed cadence instead of trusting a
    /// stale mark.
    fn poll_missing_tracks(&mut self, c: &mut ServiceContext) {
        if self.exiting {
            return;
        }
        let snapshot = c.graph.snapshot_ref();
        let nodes: Vec<NodeId> = snapshot
            .nodes
            .iter()
            .filter(|state| state.media.is_some())
            .map(|state| state.id)
            .collect();
        let Some(node) = self.playback_probe.due(&nodes) else {
            return;
        };
        let Some(media) = snapshot.node(node).and_then(|state| state.media.as_ref()) else {
            return;
        };
        let tracks = media
            .active()
            .map_or(&[][..], |list| list.tracks.as_slice());
        let missing = missing_indexes(tracks);
        let observed = c.media_playback.cards(snapshot);
        let old = observed
            .iter()
            .find(|card| card.node == node)
            .map(|card| card.missing.clone())
            .unwrap_or_default();
        for index in &old {
            if !missing.contains(index) {
                c.media_playback.unmark_missing(node, *index);
            }
        }
        for index in &missing {
            if !old.contains(index) {
                c.media_playback.mark_missing(node, *index);
            }
        }
    }

    /// Exit path: every session stops and drops on the cleanup lane so the
    /// drain can finish (`is_drained` counts the map), and the lines are
    /// told `Stopped` so no playback story survives the shutdown.
    pub(super) fn retire_playback(&mut self, c: &mut ServiceContext) {
        let nodes: Vec<NodeId> = self.playback_sessions.keys().copied().collect();
        for node in nodes {
            let Some(owned) = self.playback_sessions.remove(&node) else {
                continue;
            };
            owned.session.stop();
            c.media_playback
                .observe(node, MediaPhase::Stopped, 0, None, 0);
            self.dispose_playback(c, owned);
        }
    }

    /// Dropping a session joins its worker, so it belongs on the cleanup
    /// lane. The reserved permit guarantees admission.
    fn dispose_playback(&mut self, c: &mut ServiceContext, owned: OwnedPlayback) {
        let OwnedPlayback {
            session, cleanup, ..
        } = owned;
        let job: Job = Box::new(move || drop(session));
        if c.defer_reserved_cleanup(cleanup, job).is_err() {
            unreachable!("playback cleanup permit belongs to context");
        }
    }
}

#[cfg(test)]
#[path = "playback_tests.rs"]
mod tests;
