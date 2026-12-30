//! Managed playback lines: a transport request becomes a
//! [`PlaybackSession`] bound to the running owner's media endpoint, and the
//! poll phase folds the worker's statuses back into the context-side media
//! lines. One session per media playlist node at most; the session is
//! spawned here and dropped on the cleanup lane (`dispose_playback`),
//! mirroring the recording lifecycle. When the endpoint a session claimed
//! goes away — its owner is replaced, or a structural edit swaps the
//! endpoint inside the same owner — the session parks for the rebind poll
//! (`poll_playback_rebinds`) and continues at the position the listener
//! actually heard; the exit path (`retire_playbacks`) stops every session
//! instead. A session that cannot serve the transport it was handed (an
//! exited worker, a changed channel shape) returns the claimed control half
//! to the endpoint, so a fresh session — or a later transport action — can
//! claim it again instead of finding a lease that nothing can ever release.

use super::*;
use crate::service::{
    MediaAction, MediaPhase, PlayMode, PlayerCommand, missing_indexes, quantized_ms,
};

use moiren_engine::media::MediaFeed;
use moiren_media::{PlaybackSession, PlaybackState, ReattachError};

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
    /// The feed went away (owner retired, endpoint replaced): the session
    /// waits for the new owner's endpoint. The rebind poll clears it.
    rebinding: bool,
    /// Whether the line was playing when the feed went away; decides
    /// between resuming and staying paused after the rebind.
    was_playing: bool,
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
            // The line already reports the target position; the engine drops
            // the jump itself when a load, a stop or an owner swap owns the
            // ring. A node without a live session has nothing to jump.
            Some(PlayerCommand::Seek { position_ms }) => {
                if let Some(owned) = self.playback_sessions.get_mut(&node) {
                    owned.session.seek(position_ms);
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
            // The transport action already refuses to play without a
            // running session; a concurrent stop can still land here.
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
                    // The endpoint's single control half is out and no session
                    // in the map owns it (a live one takes the early branch
                    // above), so nothing on a later tick can give it back: an
                    // SPSC ring cannot take a second producer, and only an
                    // explicit release by a parked session or an endpoint
                    // replacement re-arms the claim. Retrying would leave the
                    // line claiming a playback that never starts; fail it with
                    // the existing cause instead.
                    log::warn!(
                        target: "moiren::media",
                        "media feed already claimed: node={node:?}"
                    );
                    c.media_playback
                        .fail(node, fault_causes::MEDIA_PLAYER_UNAVAILABLE);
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
                rebinding: false,
                was_playing: false,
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
        // An endpoint replacement inside a live owner arrives without a
        // `retire` (a `buffer_frames` edit), so the poll looks for it here
        // where an owner swap that raced past `detach_playbacks` is caught
        // too. Parked sessions re-enter through the rebind poll.
        self.poll_playback_revokes(c);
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
            if let Some(index) = self.retire_dead_playback(c, node) {
                restarts.push((node, index));
            }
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

    /// One structural rebuild or an owner replacement retires the endpoint a
    /// session claimed: the slot's current feed is unclaimed (`Some`) while
    /// the session still holds its own claim — `claim_feed` took the old
    /// endpoint's feed out for good, and only a replacement puts a feed
    /// back. Every such session parks for the rebind poll, exactly like
    /// [`Self::detach_playbacks`].
    fn poll_playback_revokes(&mut self, c: &mut ServiceContext) {
        let Some(owner) = self.owner.as_ref() else {
            return;
        };
        let nodes: Vec<NodeId> = self.playback_sessions.keys().copied().collect();
        for node in nodes {
            let Some(owned) = self.playback_sessions.get_mut(&node) else {
                continue;
            };
            if owned.rebinding {
                continue;
            }
            // A missing slot reads as "no evidence" this tick: the graph
            // check above owns the node-gone case and `install_readers`
            // swaps the slot atomically, so a persistent error means the
            // session stalls honestly instead of being dropped on a hunch.
            let revoked = owner
                .observer
                .media_feed(node)
                .is_ok_and(|endpoint| endpoint.capacity_frames().is_some());
            if !revoked {
                continue;
            }
            owned.was_playing = c.media_playback.phase(node) == Some(MediaPhase::Playing);
            owned.session.pause();
            owned.rebinding = true;
            c.media_playback.hold(node);
        }
    }

    /// The owner is being replaced, not torn down: park every live session
    /// on its dead feed. The rebind poll attaches the replacement owner's
    /// endpoint as soon as it runs; `was_playing` records the line's phase —
    /// not the session's, whose state already reads Paused once a track
    /// switch is in flight — so the rebind resumes exactly what sounded.
    pub(super) fn detach_playbacks(&mut self, c: &mut ServiceContext) {
        for (node, owned) in &mut self.playback_sessions {
            if owned.rebinding {
                continue;
            }
            owned.was_playing = c.media_playback.phase(*node) == Some(MediaPhase::Playing);
            owned.session.pause();
            owned.rebinding = true;
            c.media_playback.hold(*node);
        }
    }

    /// Attach rebinding sessions to the running owner's media endpoint,
    /// mirroring `poll_recording_rebinds`. A session whose node left the
    /// graph is dropped; a claim that fails outright fails the line; a
    /// refused reattach retires the session, parks the returned control half
    /// back in the endpoint and restarts the held track on a session matched
    /// to the replacement transport.
    pub(super) fn poll_playback_rebinds(
        &mut self,
        c: &mut ServiceContext,
        snapshot: &host::ProjectSnapshot,
    ) {
        if self.exiting || snapshot.state.execution != ExecutionState::Running {
            return;
        }
        let rebinding: Vec<NodeId> = self
            .playback_sessions
            .iter()
            .filter(|(_, owned)| owned.rebinding)
            .map(|(node, _)| *node)
            .collect();
        for node in rebinding {
            let Some(owner) = self.owner.as_ref() else {
                return;
            };
            // A session whose node left the graph has nothing to reattach
            // to; `sync_graph` already dropped its line, and disposal here
            // matches the head loop of `poll_playback`.
            if c.graph
                .snapshot_ref()
                .node(node)
                .is_none_or(|state| state.media.is_none())
            {
                if let Some(owned) = self.playback_sessions.remove(&node) {
                    self.dispose_playback(c, owned);
                }
                continue;
            }
            let sample_rate = owner.audio_settings.processing.sample_rate;
            let claimed = owner
                .observer
                .media_feed(node)
                .map_err(|error| std::io::Error::new(std::io::ErrorKind::NotConnected, error))
                .and_then(|endpoint| endpoint.claim_feed());
            match claimed {
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    // Claimed for this endpoint generation: the replacement
                    // endpoint has not taken the slot yet. The ordinary
                    // shape of the swap window; retry on a later poll
                    // without logging.
                    continue;
                }
                Err(error) => {
                    log::warn!(
                        target: "moiren::media",
                        "media feed not rebindable: node={node:?} error={error}"
                    );
                    c.media_playback
                        .fail(node, fault_causes::MEDIA_PLAYER_UNAVAILABLE);
                    if let Some(owned) = self.playback_sessions.remove(&node) {
                        self.dispose_playback(c, owned);
                    }
                }
                Ok(feed) => {
                    let Some(owned) = self.playback_sessions.get_mut(&node) else {
                        continue;
                    };
                    match owned.session.reattach(feed, sample_rate) {
                        Ok(()) => {
                            owned.rebinding = false;
                            // Readings ride the new owner's rate grid.
                            owned.sample_rate = sample_rate;
                            if owned.was_playing {
                                // A play that lands on an in-flight load
                                // becomes that load's autoplay choice, so
                                // this is safe with a parked switch too.
                                owned.session.play();
                            }
                            log::info!(
                                target: "moiren::media",
                                "playback reattached: node={node:?}"
                            );
                        }
                        Err(refusal) => {
                            let (reason, feed) = refusal.into_parts();
                            match reason {
                                ReattachError::ChannelMismatch { expected, got } => {
                                    log::warn!(
                                        target: "moiren::media",
                                        "media reattach channel mismatch: node={node:?} expected={expected} got={got}"
                                    );
                                }
                                ReattachError::Closed => {
                                    log::warn!(
                                        target: "moiren::media",
                                        "media reattach refused by an exited worker: node={node:?}"
                                    );
                                }
                            }
                            // The session cannot serve the replacement
                            // transport: its worker exited, or the held track
                            // cannot fill the replacement plan's channel shape.
                            // Neither refusal says the track is broken, so the
                            // line keeps its story instead of failing.
                            let was_playing = owned.was_playing;
                            let holds_track = matches!(
                                c.media_playback.phase(node),
                                Some(MediaPhase::Playing | MediaPhase::Paused)
                            );
                            let selected = c.media_playback.selection(node);
                            let Some(owned) = self.playback_sessions.remove(&node) else {
                                continue;
                            };
                            self.dispose_playback(c, owned);
                            // A control half cannot be claimed twice: park the
                            // returned one back in its endpoint so the ordinary
                            // start path claims exactly this feed and spawns a
                            // session matched to the replacement shape.
                            self.release_playback_feed(node, feed);
                            if holds_track && let Some(index) = selected {
                                // The fresh session has no position anchor from
                                // the retired one, so the held track restarts
                                // (paused when the line was paused).
                                self.start_playback(c, node, index, was_playing);
                            }
                        }
                    }
                }
            }
        }
    }

    /// A session whose worker exited (the decode pipeline panicked) serves
    /// no further command: the track takes the same skip-or-fail story as a
    /// decode error and the session drops on the cleanup lane. The endpoint's
    /// control half returns to the endpoint first, so a successor session (or
    /// a later transport action) can claim the transport again instead of
    /// finding an orphaned lease. Returns the successor index to spawn, if
    /// any.
    fn retire_dead_playback(&mut self, c: &mut ServiceContext, node: NodeId) -> Option<usize> {
        let owned = self.playback_sessions.remove(&node)?;
        log::warn!(target: "moiren::media", "media worker exited: node={node:?}");
        // An exited worker never pushes again: reclaim the ring before the
        // session drops, or the claim would outlive the only producer it had.
        let reclaimed = owned.session.reclaim_feed();
        let restart = c.media_playback.failed(
            node,
            c.graph.snapshot_ref(),
            fault_causes::MEDIA_FILE_UNREADABLE,
        );
        self.dispose_playback(c, owned);
        if let Some(feed) = reclaimed {
            self.release_playback_feed(node, feed);
        }
        restart
    }

    /// Parks a claimed control half back in its media endpoint, where the
    /// ordinary start path (or a later transport action) claims it again. A
    /// replaced endpoint already carries its own half, so the engine refuses
    /// this one — it belongs to the retired plan and drops there.
    fn release_playback_feed(&self, node: NodeId, feed: MediaFeed) {
        let Some(owner) = self.owner.as_ref() else {
            return;
        };
        match owner.observer.media_feed(node) {
            Ok(handle) => {
                let _ = handle.release_feed(feed);
            }
            Err(error) => log::debug!(
                target: "moiren::media",
                "media feed not releasable: node={node:?} error={error}"
            ),
        }
    }

    /// Exit path: every session stops and drops on the cleanup lane so the
    /// drain can finish (`is_drained` counts the map), and the lines are
    /// told `Stopped` so no playback story survives the shutdown.
    pub(super) fn retire_playbacks(&mut self, c: &mut ServiceContext) {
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
    pub(super) fn dispose_playback(&mut self, c: &mut ServiceContext, owned: OwnedPlayback) {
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
