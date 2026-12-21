//! Control-side playback session API and its shared mailbox.
//!
//! The decode/resample worker and its ordering protocol live in [`worker`].
use std::{
    io,
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::{Builder, JoinHandle},
    time::Duration,
};

use moiren_threads::{ThreadClass, register_thread};

use moiren_engine::media::{MediaFeed, MediaGate};

use crate::MediaError;

mod worker;

use worker::Worker;

/// Frames the worker asks the decoder for per fill step. The decoder may
/// return more (one packet overshoot); the resampler input is chunked at its
/// own [`Resampler::MAX_INPUT_FRAMES`](crate::resample::Resampler::MAX_INPUT_FRAMES)
/// regardless.
const DECODE_FRAMES: usize = 4096;

/// The ring fill target, as a fraction of capacity. Keeping ~30 % headroom
/// absorbs scheduling jitter of the RT consumer without letting the worker
/// busy-cycle against a nearly full ring.
const HIGH_WATER_NUM: usize = 7;
const HIGH_WATER_DEN: usize = 10;

/// Worker sleep budgets. While playing, the budget is derived from the
/// headroom above the watermark (clamped so command latency stays at a few
/// tens of ms); Miri runs whole suites slowly, so the poll budget widens
/// there.
const PLAY_SLEEP_MIN: Duration = Duration::from_millis(2);
const PLAY_SLEEP_MAX: Duration = Duration::from_millis(40);
const WAIT_POLL: Duration = if cfg!(miri) {
    Duration::from_millis(20)
} else {
    Duration::from_millis(5)
};

fn high_water(capacity_frames: usize) -> usize {
    capacity_frames * HIGH_WATER_NUM / HIGH_WATER_DEN
}

/// How the worker sleeps between iterations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SleepPlan {
    /// Nothing can progress on its own: no drain wait to advance and no
    /// playing track to top up. Wait until a command, a replacement feed or
    /// a shutdown wakes the condvar — zero timed wakeups while a session
    /// sits idle, paused, finished or failed.
    UntilSignal,
    /// Something can progress on its own; re-check after this budget.
    Poll(Duration),
}

/// Pure decision, unit-tested: only a pending drain wait or a playing track
/// earns a finite poll budget; every other state waits for a signal. All
/// three wake sources notify — `enqueue` and `reattach` via `notify_one`,
/// `Drop` via shutdown + `notify_all` — and each holds the condvar's own
/// lock across its state write, so the sleeping worker cannot miss one.
fn sleep_plan(
    waiting: bool,
    state: PlaybackState,
    track_loaded: bool,
    playing_budget: Duration,
) -> SleepPlan {
    if waiting {
        return SleepPlan::Poll(WAIT_POLL);
    }
    if state == PlaybackState::Playing && track_loaded {
        return SleepPlan::Poll(playing_budget);
    }
    SleepPlan::UntilSignal
}

/// The play/pause intent a command still waiting in the mailbox carries for
/// a track that is opening right now — or that a pending seek will settle
/// once it lands. Pure, unit-tested; a waiting stop carries none because it
/// voids the open instead.
fn waiting_autoplay(waiting: Option<&Command>) -> Option<bool> {
    match waiting {
        Some(Command::Play) => Some(true),
        Some(Command::Pause) => Some(false),
        // Play/pause that arrived after that load was enqueued folded into
        // its autoplay, so the pending load carries the newest intent.
        Some(Command::Load(pending)) => Some(pending.autoplay),
        // A pending seek settles its own folded intent at its verdict.
        Some(Command::Seek { autoplay, .. }) => *autoplay,
        Some(Command::Stop) | None => None,
    }
}

/// Converts a frame count between rates through `u128` so hours of 384 kHz
/// audio cannot overflow.
fn rescale_frames(frames: u64, from_rate: u32, to_rate: u32) -> u64 {
    if from_rate == to_rate || from_rate == 0 || to_rate == 0 {
        return frames;
    }
    u64::try_from(u128::from(frames) * u128::from(to_rate) / u128::from(from_rate))
        .unwrap_or(u64::MAX)
}

/// Where a pending load opens its bytes from. The worker owns the open: no
/// public method performs disk IO, so `load(path)` carries only the path and
/// the worker does `File::open` on its own thread.
enum OpenSource {
    Path(PathBuf),
    Memory(Box<dyn symphonia::core::io::MediaSource>),
}

struct LoadRequest {
    /// Identifies this load in [`PlaybackStatus::load_id`]. `enqueue` hands
    /// it out under the mailbox lock, so ids rise in enqueue order; the
    /// callers only place a zero.
    id: u64,
    open: OpenSource,
    autoplay: bool,
}

/// Worker mailbox. A not-yet-taken user command is superseded by intent
/// rather than dropped: play/pause arriving before a pending load become that
/// load's autoplay choice, stop cancels the load outright.
enum Command {
    Load(LoadRequest),
    Play,
    Pause,
    Stop,
    /// Jump within the loaded track. `autoplay` is a play/pause intent that
    /// arrived after the seek and folded into it, with the same meaning as
    /// `LoadRequest::autoplay`: `Some(true)` plays from the target, `Some`
    /// (`false`) holds paused there, `None` follows the state the track had
    /// when the seek began.
    Seek {
        position_ms: u32,
        autoplay: Option<bool>,
    },
}

/// How a seek resumes the loaded track once its drain finishes.
struct SeekResume {
    /// The target in the source's own frame grid (what the decoder seeks to).
    target_src: u64,
    /// The target in processed-rate frames (what `(origin, baseline)`
    /// anchors to).
    target: u64,
    /// Whether the track was playing when the seek began. A play/pause that
    /// lands during the drain rewrites this instead of touching the gate.
    was_playing: bool,
    /// A play/pause folded into the seek while it waited in the mailbox;
    /// `None` follows `was_playing`.
    autoplay: Option<bool>,
}

/// What to do once a drain finishes (or times out).
enum DrainNext {
    /// Open the requested track on the drained ring.
    Track(LoadRequest),
    /// The track reached EOF and the listener consumed the tail: finish.
    Finish,
    /// A stop abandoned the track: only settle the gate back to Idle.
    Idle,
    /// Resume the loaded track at a new position.
    Seek(SeekResume),
}

/// State the worker alone writes (except the immediate pause/stop gate
/// flips, which reconcile through the mailbox).
struct Core {
    feed: Option<MediaFeed>,
    /// Position anchor for the current track: `origin` is the track position
    /// (processed-rate frames) of the first frame queued after the last
    /// track boundary, and `baseline` is the `played_frames()` value
    /// captured together with it. The listener-heard position is
    /// `origin + played_frames - baseline`; pauses freeze it because the
    /// paused gate never dequeues.
    origin: u64,
    baseline: u64,
    state: PlaybackState,
    total_frames: Option<u64>,
    error: Option<MediaError>,
    loop_current: bool,
    /// Id of the load the other fields describe; `0` before any load.
    load_id: u64,
    /// The worker took a load and its track is not queued yet (ring
    /// draining, file opening, or parked until a reattach).
    switching: bool,
}

impl Core {
    /// The track position the listener has reached, in processed-rate
    /// frames (the anchor moves when a seek retargets it).
    fn position_frames(&self) -> u64 {
        self.feed.as_ref().map_or(self.origin, |feed| {
            self.origin
                .saturating_add(feed.played_frames().saturating_sub(self.baseline))
        })
    }
}

struct Shared {
    /// User-intent mailbox (`load`/`play`/`pause`/`stop`). Only control
    /// threads touch it. Its lock also orders `pause`/`stop`'s immediate
    /// flip against the worker's switch verdict, which reads the mailbox
    /// under the same lock. Guards `next_load_id` with it.
    cmd: Mutex<Option<Command>>,
    /// Id of the last enqueued load; rises under the mailbox lock so ids
    /// follow enqueue order even when two threads load at once.
    next_load_id: AtomicU64,
    /// Replacement feed for `reattach`, kept apart from the mailbox so an
    /// infrastructure swap can never be overwritten by a user command.
    pending_feed: Mutex<Option<(MediaFeed, u32)>>,
    signal: Condvar,
    core: Mutex<Core>,
    shutdown: AtomicBool,
    /// Set right before the worker returns; `reattach` refuses afterwards.
    closed: AtomicBool,
}

impl Shared {
    fn core(&self) -> MutexGuard<'_, Core> {
        // Poisoning only happens if the worker panicked; the panic handler
        // still publishes Failed, so recovering the guard keeps the session
        // observable instead of deadlocking callers.
        self.core
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Puts `cmd` in the mailbox, superseding a pending command by intent
    /// rather than dropping it. A load is given the next id under the same
    /// lock and returned as `Some(id)`.
    fn enqueue(&self, cmd: Command) -> Option<u64> {
        let mut slot = self.cmd.lock().unwrap_or_else(|p| p.into_inner());
        let id = self.place(&mut slot, cmd);
        drop(slot);
        self.signal.notify_one();
        id
    }

    /// [`Self::enqueue`] as one section with the caller's immediate gate
    /// flip: `flip` runs under the core lock while the mailbox lock is held,
    /// so the worker's switch verdict (which reads the mailbox under that
    /// same lock) meets either both or neither.
    fn enqueue_flipping(&self, cmd: Command, flip: impl FnOnce(&mut Core)) {
        let mut slot = self.cmd.lock().unwrap_or_else(|p| p.into_inner());
        flip(&mut self.core());
        self.place(&mut slot, cmd);
        drop(slot);
        self.signal.notify_one();
    }

    /// The mailbox rule: a not-yet-taken command is superseded by intent
    /// rather than dropped, except where a track change is involved — a load
    /// or a stop voids a pending seek (positions do not carry across
    /// tracks), and a seek against a pending load or stop is dropped for the
    /// same reason. A load is given the next id under the caller's lock and
    /// returned as `Some(id)`.
    fn place(&self, slot: &mut Option<Command>, cmd: Command) -> Option<u64> {
        let (cmd, id) = match cmd {
            Command::Load(mut request) => {
                let id = self.next_load_id.fetch_add(1, Ordering::Relaxed) + 1;
                request.id = id;
                (Command::Load(request), Some(id))
            }
            other => (other, None),
        };
        *slot = Some(match slot.take() {
            None => cmd,
            Some(Command::Load(mut pending)) => match cmd {
                Command::Play => {
                    pending.autoplay = true;
                    Command::Load(pending)
                }
                Command::Pause => {
                    pending.autoplay = false;
                    Command::Load(pending)
                }
                // A stop cancels a not-yet-opened load outright; a seek
                // against it is dropped — the track is about to change and
                // positions do not carry across tracks — so the load stands.
                Command::Stop | Command::Load(_) => cmd,
                Command::Seek { .. } => Command::Load(pending),
            },
            // A pending stop voids the track outright: a seek has nothing
            // left to position, so it is dropped and the stop stands.
            Some(Command::Stop) => match cmd {
                Command::Seek { .. } => Command::Stop,
                other => other,
            },
            // A pending seek: the newest position wins; a play/pause folds
            // into the intent the seek's verdict settles; a load or a stop
            // cancels the seek outright.
            Some(Command::Seek {
                position_ms,
                autoplay,
            }) => match cmd {
                Command::Seek {
                    position_ms: newest,
                    ..
                } => Command::Seek {
                    position_ms: newest,
                    autoplay,
                },
                Command::Play => Command::Seek {
                    position_ms,
                    autoplay: Some(true),
                },
                Command::Pause => Command::Seek {
                    position_ms,
                    autoplay: Some(false),
                },
                Command::Load(_) | Command::Stop => cmd,
            },
            // Play/pause pending: the seek carries the intent its verdict
            // settles; anything else is the newest user intent.
            Some(pending @ (Command::Play | Command::Pause)) => match cmd {
                Command::Seek { position_ms, .. } => Command::Seek {
                    position_ms,
                    autoplay: Some(matches!(pending, Command::Play)),
                },
                other => other,
            },
        });
        id
    }

    fn take_command(&self) -> Option<Command> {
        self.cmd.lock().unwrap_or_else(|p| p.into_inner()).take()
    }

    fn take_feed(&self) -> Option<(MediaFeed, u32)> {
        self.pending_feed
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackState {
    Idle,
    Playing,
    Paused,
    Finished,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaybackStatus {
    pub state: PlaybackState,
    /// The track position the listener has reached, in processed-rate
    /// frames. Continuous across pauses, resumes and owner swaps; restarts
    /// at zero when single-track looping rewinds to the track start, and a
    /// seek moves the anchor to its target.
    pub position_frames: u64,
    /// Current track's total length in processed-rate frames; `None` when
    /// neither container nor codec advertised a trustworthy length.
    pub total_frames: Option<u64>,
    pub underruns: u64,
    pub error: Option<MediaError>,
    /// Whether single-track looping is enabled (an echo of the request).
    pub loop_current: bool,
    /// Id of the load the other fields describe (`0` before any load). It is
    /// published together with the first reading of a new load, so a status
    /// still naming the previous load — including its `Finished`/`Failed`
    /// verdict and position — predates the `load` call that superseded it.
    pub load_id: u64,
    /// The worker took the load but its track is not queued yet: the ring is
    /// draining, the file is opening, or the load is parked until a
    /// reattach. Nothing sounds; position and length read `0`/`None`.
    pub switching: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReattachError {
    /// The replacement feed carries a different channel count than the
    /// transport the session currently serves.
    ChannelMismatch { expected: usize, got: usize },
    /// The worker has exited (session dropped, or it panicked and published
    /// `Failed`); no replacement feed can be served anymore.
    Closed,
}

/// Why [`PlaybackSession::reattach`] refused a replacement feed, together
/// with the feed itself. A refusal installs nothing, so the caller keeps the
/// control half and can hand it to a session that matches the replacement
/// transport (or back to its endpoint) instead of dropping the endpoint's
/// only claim on the floor.
pub struct ReattachRefusal {
    reason: ReattachError,
    feed: MediaFeed,
}

impl ReattachRefusal {
    /// Why the feed was refused.
    pub fn reason(&self) -> ReattachError {
        self.reason
    }

    /// Splits the refusal into its reason and the returned feed.
    pub fn into_parts(self) -> (ReattachError, MediaFeed) {
        (self.reason, self.feed)
    }
}

impl std::fmt::Debug for ReattachRefusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ReattachRefusal")
            .field("reason", &self.reason)
            .finish_non_exhaustive()
    }
}

/// Owns a control-side worker thread that fills one [`MediaFeed`] from a
/// media file. Commands are non-blocking; the worker does all decoding,
/// resampling, channel mapping, and file IO.
///
/// `Drop` requests a stop and joins the worker: release the session on a
/// control-side reclamation path, never inside an audio callback. `stop`
/// first makes the subsequent join bounded even while the worker would
/// otherwise wait for a drain.
pub struct PlaybackSession {
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
}

impl PlaybackSession {
    /// Spawns the `moiren-media` worker for `feed`. `processing_rate` is the
    /// engine's processing sample rate; decoded audio is resampled to it
    /// before the channel mapping into the feed's channel count.
    pub fn spawn(feed: MediaFeed, processing_rate: u32) -> io::Result<Self> {
        let shared = Arc::new(Shared {
            cmd: Mutex::new(None),
            next_load_id: AtomicU64::new(0),
            pending_feed: Mutex::new(None),
            signal: Condvar::new(),
            core: Mutex::new(Core {
                feed: Some(feed),
                origin: 0,
                baseline: 0,
                state: PlaybackState::Idle,
                total_frames: None,
                error: None,
                loop_current: false,
                load_id: 0,
                switching: false,
            }),
            shutdown: AtomicBool::new(false),
            closed: AtomicBool::new(false),
        });
        // Registration is parent-side by contract; the guard travels into the
        // closure and retires the row whenever the thread ends.
        let thread_guard = register_thread("moiren-media", ThreadClass::Control);
        let worker_shared = Arc::clone(&shared);
        let exit_shared = Arc::clone(&shared);
        let worker = Builder::new().name("moiren-media".into()).spawn(move || {
            thread_guard.enter();
            let mut worker = Worker::new(worker_shared, processing_rate);
            // Diagnostic fallback: a panic inside the pipeline is
            // surfaced as a data verdict (Corrupt) rather than crashing
            // the process; the thread still exits so `reattach` reports
            // `Closed` afterwards.
            let result = catch_unwind(AssertUnwindSafe(|| worker.run()));
            if result.is_err() {
                let mut core = exit_shared.core();
                core.state = PlaybackState::Failed;
                core.error = Some(MediaError::Corrupt);
                core.switching = false;
            }
            exit_shared.closed.store(true, Ordering::Release);
        })?;
        Ok(Self {
            shared,
            worker: Some(worker),
        })
    }

    /// Enqueues opening the file at `path` and returns the load's id (see
    /// [`PlaybackStatus::load_id`]). Non-blocking; the worker opens, probes
    /// and decodes, so a missing or unreadable path surfaces asynchronously
    /// as `Failed` with `MediaError::NotFound`/`Io` in `status()`.
    pub fn load(&self, path: PathBuf, autoplay: bool) -> u64 {
        self.shared
            .enqueue(Command::Load(LoadRequest {
                id: 0,
                open: OpenSource::Path(path),
                autoplay,
            }))
            .expect("a load is given an id")
    }

    /// Like [`Self::load`], but takes an already-open byte source (file or
    /// in-memory cursor) so tests can run without filesystem access.
    pub fn load_source(
        &self,
        source: Box<dyn symphonia::core::io::MediaSource>,
        autoplay: bool,
    ) -> u64 {
        self.shared
            .enqueue(Command::Load(LoadRequest {
                id: 0,
                open: OpenSource::Memory(source),
                autoplay,
            }))
            .expect("a load is given an id")
    }

    /// Whether the worker has exited. That only happens when the pipeline
    /// panicked on a track (published as `Failed` first) or when the session
    /// is being dropped: commands are no longer served and a reattach is
    /// refused, so an owner must spawn a new session to play on.
    pub fn is_closed(&self) -> bool {
        self.shared.closed.load(Ordering::Acquire)
    }

    /// Reclaims the endpoint's control half from a session whose worker has
    /// exited. A dead worker never pushes into the ring again, so the owner
    /// must hand the half to a successor session or return it to its
    /// endpoint; otherwise the endpoint's one-shot claim outlives the only
    /// session that could ever use it. Returns `None` while the worker is
    /// alive: it still owns the ring.
    pub fn reclaim_feed(&self) -> Option<MediaFeed> {
        if !self.shared.closed.load(Ordering::Acquire) {
            return None;
        }
        // The worker publishes `closed` after its last write, so no pending
        // replacement can be installed anymore. Prefer it over the installed
        // feed: a reattach that landed just before the exit never swapped it
        // in, and it is the half the replacement endpoint handed out.
        let feed = if let Some((feed, _rate)) = self.shared.take_feed() {
            feed
        } else {
            let mut core = self.shared.core();
            core.feed.take()?
        };
        // The exited worker left the gate in whatever phase it died in; a
        // handed-out ring must not keep draining a dead span into the output.
        feed.set_gate(MediaGate::Idle);
        Some(feed)
    }

    /// Enqueues resuming from [`PlaybackState::Paused`] with the queued audio
    /// preserved. Non-blocking; the worker reopens the gate and the position
    /// continues from where the pause froze it.
    pub fn play(&self) {
        self.shared.enqueue(Command::Play);
    }

    /// Pauses immediately: the gate flips to [`MediaGate::Paused`] on the
    /// caller's thread (queued audio is preserved, so a later `play` resumes
    /// seamlessly) and the state turns `Paused`. The reconciling command
    /// keeps the ordering against a load that is still in flight: a pause
    /// that lands mid-switch opens the new track paused, whenever the worker
    /// gets to it.
    pub fn pause(&self) {
        self.shared.enqueue_flipping(Command::Pause, |core| {
            if core.state == PlaybackState::Playing
                && let Some(feed) = core.feed.as_ref()
            {
                feed.set_gate(MediaGate::Paused);
                core.state = PlaybackState::Paused;
            }
        });
    }

    /// Jumps within the loaded track to `position_ms`, clamped to the track's
    /// length. Non-blocking: the worker discards the queued audio, moves the
    /// decoder, prefills the ring, and resumes in the state the track had —
    /// a playing track keeps playing from the new position, a paused one
    /// holds there. The load's identity, the phase and the track length are
    /// unchanged; only the published position moves, and it reads the
    /// target from the call on. A seek that lands while no track is loaded,
    /// or while a load, a stop or an owner swap owns the ring, is dropped:
    /// positions do not carry across tracks.
    pub fn seek(&self, position_ms: u32) {
        self.shared.enqueue(Command::Seek {
            position_ms,
            autoplay: None,
        });
    }

    /// Stops immediately: the gate flips to [`MediaGate::Draining`] so the RT
    /// side discards the queued audio, the position zeroes (the position
    /// anchor resets at the current `played_frames`), and the state turns
    /// `Idle`. A load the worker is still switching to is abandoned with the
    /// track, down to one that is still opening when the stop lands. The
    /// worker drops the track and settles the gate back to `Idle` once the
    /// ring is empty.
    pub fn stop(&self) {
        self.shared.enqueue_flipping(Command::Stop, |core| {
            if core.state != PlaybackState::Idle
                && let Some(feed) = core.feed.as_ref()
            {
                let played = feed.played_frames();
                feed.set_gate(MediaGate::Draining);
                core.origin = 0;
                core.baseline = played;
                core.state = PlaybackState::Idle;
                core.total_frames = None;
                core.error = None;
                core.switching = false;
            }
        });
    }

    /// Toggles single-track looping: at EOF the worker rewinds the decoder to
    /// the stream start instead of finishing, so the loop seam stays inside
    /// the ring. Echoed in [`PlaybackStatus::loop_current`].
    pub fn set_loop_current(&self, enabled: bool) {
        self.shared.core().loop_current = enabled;
    }

    /// Snapshots the current playback status. Never blocks on the worker.
    pub fn status(&self) -> PlaybackStatus {
        let core = self.shared.core();
        PlaybackStatus {
            state: core.state,
            position_frames: core.position_frames(),
            total_frames: core.total_frames,
            underruns: core.feed.as_ref().map_or(0, MediaFeed::underruns),
            error: core.error,
            loop_current: core.loop_current,
            load_id: core.load_id,
            switching: core.switching,
        }
    }

    /// Hands the session a replacement (empty) feed after an engine owner
    /// swap and continues from the position the listener actually heard: the
    /// decoder seeks to that position, the new ring is prefilled, and a
    /// playing session keeps playing while a paused one stays paused.
    ///
    /// The channel-count check runs on the caller's thread; the swap itself
    /// is performed by the worker on its next iteration. A second call before
    /// the worker reacts replaces the pending one. The retired feed is
    /// dropped off the RT path (its RT half vanished with the old plan).
    ///
    /// A refusal hands the feed back inside [`ReattachRefusal`]: the caller
    /// still owns the control half and can spawn a session that matches the
    /// replacement transport.
    pub fn reattach(&self, feed: MediaFeed, processing_rate: u32) -> Result<(), ReattachRefusal> {
        if self.shared.closed.load(Ordering::Acquire) {
            return Err(ReattachRefusal {
                reason: ReattachError::Closed,
                feed,
            });
        }
        let expected = {
            let core = self.shared.core();
            let Some(current) = core.feed.as_ref() else {
                return Err(ReattachRefusal {
                    reason: ReattachError::Closed,
                    feed,
                });
            };
            current.channels()
        };
        let got = feed.channels();
        if expected != got {
            return Err(ReattachRefusal {
                reason: ReattachError::ChannelMismatch { expected, got },
                feed,
            });
        }
        {
            // Hold the mailbox lock (the condvar's own) across the
            // pending-feed write so the sleeping worker cannot miss the
            // swap between its own checks: either its under-lock check sees
            // the feed, or it released the lock inside `wait` and the
            // notify below wakes it.
            let guard = self.shared.cmd.lock().unwrap_or_else(|p| p.into_inner());
            *self
                .shared
                .pending_feed
                .lock()
                .unwrap_or_else(|p| p.into_inner()) = Some((feed, processing_rate));
            drop(guard);
        }
        self.shared.signal.notify_one();
        Ok(())
    }
}

impl Drop for PlaybackSession {
    fn drop(&mut self) {
        {
            // Hold the mailbox lock (the condvar's own) across the store so
            // the sleeping worker cannot re-check shutdown between this
            // store and the notify below: either its under-lock check sees
            // `true`, or it released the lock inside `wait` and the notify
            // wakes it. Makes the join immediate even for a zero-wakeup
            // idle session.
            let guard = self.shared.cmd.lock().unwrap_or_else(|p| p.into_inner());
            self.shared.shutdown.store(true, Ordering::Release);
            drop(guard);
        }
        self.shared.signal.notify_all();
        if let Some(worker) = self.worker.take() {
            // Bounded in practice: an idle worker waits untimed but is
            // woken by the notify above, and drains are abandoned, not
            // waited out, once shutdown is requested.
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
