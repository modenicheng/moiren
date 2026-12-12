//! Control-side playback worker: decodes, resamples and feeds the media ring.
//!
//! One [`PlaybackSession`] owns one `moiren-media` worker thread (registered
//! as [`ThreadClass::Control`]). The worker chains
//! [`Decoder`](super::decode::Decoder) → [`Resampler`](super::resample::Resampler)
//! → `map_channels` and pushes interleaved frames into the [`MediaFeed`],
//! while the public methods only enqueue commands, flip the shared gate and
//! snapshot status: they never block on the worker and never touch the
//! filesystem (the worker performs all IO, including `load`'s file open).
//!
//! Ordering rules the implementation keeps:
//!
//! - `position_frames` counts the frames the listener has actually heard
//!   from the current track's start. An `(origin, baseline)` pair is
//!   recorded at the moment the first frame after a track boundary (new
//!   load, loop rewind, reattach re-prefill) is queued into the ring:
//!   `origin` is that frame's track position in processed-rate frames and
//!   `baseline` the `played_frames()` value captured with it, so
//!   `origin + played_frames - baseline` survives pauses, resumes and owner
//!   swaps and only restarts at a track restart.
//! - A seek jumps within the loaded track: the `(origin, baseline)` pair is
//!   rewritten to the target up front — the draining gate dequeues without
//!   advancing `played_frames`, so the published position reads the target
//!   and holds while the queued audio is discarded — then the decoder is
//!   seeked and the prefill re-anchors the pair onto the target. The state
//!   and the phase flags are untouched, so a seek is invisible to the
//!   service layer except for the position. A seek that lands while no
//!   track is loaded, or while a load, a stop or a parked owner swap owns
//!   the ring, is dropped: positions do not carry across tracks.
//! - Track switches and stops drain the ring first ([`MediaGate::Draining`],
//!   bounded wait of `capacity / processing_rate + 250 ms`), then push new
//!   content. If the drain times out the RT side is gone (owner swapped
//!   away): the worker parks without pushing and without reporting an error,
//!   waiting for [`PlaybackSession::reattach`] to deliver a replacement feed.
//! - Every load gets an id, returned by the `load` call and published as
//!   [`PlaybackStatus::load_id`] once the worker takes it. Until then a
//!   status still describes the previous load, including its
//!   `Finished`/`Failed` verdict, so a caller that just asked for another
//!   track can tell the two apart. From `begin_load` to the first queued
//!   frame the status reads `switching`: position and length already belong
//!   to the incoming track (zero/`None`), whatever the old one was doing.
//! - Play, pause and stop are ordered against a switch's completion, not
//!   against the worker's next iteration. Whatever is waiting in the mailbox
//!   when the new track finishes opening settles it right there: a pause
//!   opens the track paused, a stop voids the open. A track never starts
//!   sounding after the caller paused or stopped it mid-switch, and nothing
//!   is applied a second time as a stale command.
//!
//! Every allocation, decode and file access happens on the worker or the
//! caller's control thread; nothing here ever runs on the audio thread.
use std::{
    io,
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::{Builder, JoinHandle},
    time::{Duration, Instant},
};

use super::{
    MediaError, MediaFeed, MediaGate,
    decode::{Decoded, Decoder},
    mix::map_channels,
    resample::Resampler,
};
use crate::{
    processor::builtin::MAX_CHANNELS,
    threads::{ThreadClass, register_thread},
};

/// Frames the worker asks the decoder for per fill step. The decoder may
/// return more (one packet overshoot); the resampler input is chunked at its
/// own [`Resampler::MAX_INPUT_FRAMES`] regardless.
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

/// One opened track plus the per-track pipeline state.
struct Track {
    decoder: Decoder,
    resampler: Resampler,
    src_channels: usize,
    src_rate: u32,
    duration_src: Option<u64>,
    /// The decoder reported end-of-stream (sticky until a loop rewind).
    eof: bool,
}

impl Track {
    /// Restarts the stream from its beginning without reopening the source:
    /// an accurate seek to frame 0 resets the decoder, and the resampler is
    /// reset with it. This keeps the loop seam inside the ring (the track
    /// tail stays queued ahead of the restarted head) and works for in-memory
    /// sources, where there is no file to reopen.
    fn rewind(&mut self) -> Result<(), MediaError> {
        self.decoder.seek_frames(0)?;
        self.resampler.reset();
        self.eof = false;
        Ok(())
    }
}

/// What the worker waits on between fills.
struct WaitState {
    next: DrainNext,
    deadline: Instant,
}

struct Worker {
    shared: Arc<Shared>,
    processing_rate: u32,
    track: Option<Track>,
    /// A load whose drain timed out (RT gone); completes once a reattach
    /// brings a fresh feed.
    parked: Option<LoadRequest>,
    /// A seek whose drain timed out (RT gone); completes the same way. The
    /// position already reads the target, so parking is invisible.
    parked_seek: Option<SeekResume>,
    wait: Option<WaitState>,
    /// Track position of the first frame to queue after the pending track
    /// boundary (0 for a new load or a loop rewind, the heard position for a
    /// reattach). Consumed when that frame is actually pushed, so the
    /// `(origin, baseline)` pair anchors to a frame the ring really holds.
    boundary: Option<u64>,
    /// Play/pause the worker took while a load is in flight: the newest
    /// intent decides that load's autoplay when it opens, the same rule the
    /// mailbox applies before the worker takes the load. Whatever arrives
    /// after the worker's last look is read from the mailbox by the open's
    /// verdict instead and outranks this.
    autoplay_intent: Option<bool>,
    // Pipeline scratch, reused across iterations; only growth beyond the
    // first track's layout reallocates (control side, so legal).
    decoded: Vec<f32>,
    resampled: Vec<f32>,
    /// Channel-mapped audio awaiting ring space; persists across iterations
    /// so a full ring never loses or re-decodes audio.
    mapped: Vec<f32>,
    mapped_pos: usize,
}

impl Worker {
    fn new(shared: Arc<Shared>, processing_rate: u32) -> Self {
        Self {
            shared,
            processing_rate,
            track: None,
            parked: None,
            parked_seek: None,
            wait: None,
            boundary: None,
            autoplay_intent: None,
            decoded: Vec::with_capacity(DECODE_FRAMES * MAX_CHANNELS),
            resampled: Vec::new(),
            mapped: Vec::new(),
            mapped_pos: 0,
        }
    }

    fn run(&mut self) {
        loop {
            if self.shared.shutdown.load(Ordering::Acquire) {
                break;
            }
            // Infrastructure first: a replacement feed outranks user commands
            // because parked switches and resumes both depend on it.
            if let Some((feed, rate)) = self.shared.take_feed() {
                self.swap_feed(feed, rate);
            }
            if let Some(cmd) = self.shared.take_command() {
                self.handle_command(cmd);
            }
            if self.shared.shutdown.load(Ordering::Acquire) {
                break;
            }
            self.progress_wait();
            // A parked seek means the ring still holds the audio the seek is
            // discarding (the state reads `Playing` throughout): pushing new
            // audio behind it would let the stale frames sound.
            if self.wait.is_none() && self.parked_seek.is_none() {
                self.fill(false);
            }
            let plan = self.sleep_plan();
            let guard = self.shared.cmd.lock().unwrap_or_else(|p| p.into_inner());
            if self.shared.shutdown.load(Ordering::Acquire) {
                break;
            }
            match plan {
                SleepPlan::Poll(budget) => {
                    let _ = self.shared.signal.wait_timeout(guard, budget);
                }
                SleepPlan::UntilSignal => {
                    // Zero-wakeup idle. Re-check every wake source under
                    // this lock (the condvar's own) so a signal that raced
                    // ahead of the wait cannot be lost: `enqueue` writes the
                    // very slot behind this guard, `reattach` holds this
                    // lock across the pending-feed write, and `Drop` holds
                    // it across the shutdown store. Any of them present
                    // here is handled at the top of the next iteration.
                    if guard.is_some()
                        || self
                            .shared
                            .pending_feed
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .is_some()
                    {
                        continue;
                    }
                    // `wait` returns the poison-guarded lock; dropping it
                    // releases the mailbox for the next wakeup.
                    drop(self.shared.signal.wait(guard));
                }
            }
        }
    }

    fn handle_command(&mut self, cmd: Command) {
        match cmd {
            Command::Load(request) => self.begin_load(request),
            Command::Play => {
                // While a load is in flight the caller-side flip did not
                // happen (the state already reads `Paused`): the intent
                // becomes that load's autoplay choice instead.
                if self.shared.core().switching {
                    self.autoplay_intent = Some(true);
                    return;
                }
                // While a seek drain is in flight the intent joins the
                // seek's resume verdict instead of opening the gate: the
                // ring still holds the audio being discarded, and an open
                // gate here would sound exactly that stale audio. It lands
                // in the settled intent, so it outranks the one folded into
                // the seek when it was placed (the newest intent wins).
                if let Some(WaitState {
                    next: DrainNext::Seek(resume),
                    ..
                }) = self.wait.as_mut()
                {
                    resume.was_playing = true;
                    resume.autoplay = Some(true);
                    return;
                }
                // A finish drain holds the track's last frames, and a pause
                // during it closed the gate on them: resuming reopens it so
                // the tail still plays out and the drain runs to `Finished`.
                // The drain's deadline restarts with it — the paused span
                // must not be charged against the tail's time, or a long
                // enough pause would cut the tail off mid-play when the
                // original deadline expired.
                let drain_deadline = self.drain_deadline();
                if let Some(wait) = self.wait.as_mut()
                    && matches!(&wait.next, DrainNext::Finish)
                {
                    let mut core = self.shared.core();
                    if core.state == PlaybackState::Paused
                        && let Some(feed) = core.feed.as_ref()
                    {
                        feed.set_gate(MediaGate::Playing);
                        core.state = PlaybackState::Playing;
                        wait.deadline = drain_deadline;
                    }
                    return;
                }
                let mut core = self.shared.core();
                // Only a paused track resumes; a switch or drain in flight,
                // or a parked owner swap or seek, keeps its own schedule.
                // The gate reopens without touching the position anchor: the
                // paused gate never dequeues, so the position resumes
                // exactly where it froze.
                if core.state == PlaybackState::Paused
                    && self.wait.is_none()
                    && self.parked.is_none()
                    && self.parked_seek.is_none()
                    && let Some(feed) = core.feed.as_ref()
                {
                    feed.set_gate(MediaGate::Playing);
                    core.state = PlaybackState::Playing;
                }
            }
            Command::Pause => {
                if self.shared.core().switching {
                    self.autoplay_intent = Some(false);
                    return;
                }
                // While a seek drain is in flight the caller's flip already
                // published `Paused` and closed the gate — which would stop
                // the discard dead. Re-arm the draining gate and record that
                // the seek must resume paused; the state the caller wrote
                // stands. The intent lands in the settled slot too, so it
                // outranks the one folded into the seek when it was placed.
                if let Some(WaitState {
                    next: DrainNext::Seek(resume),
                    ..
                }) = self.wait.as_mut()
                {
                    resume.was_playing = false;
                    resume.autoplay = Some(false);
                    if let Some(feed) = self.shared.core().feed.as_ref() {
                        feed.set_gate(MediaGate::Draining);
                    }
                    return;
                }
                let mut core = self.shared.core();
                if core.state == PlaybackState::Playing
                    && let Some(feed) = core.feed.as_ref()
                {
                    feed.set_gate(MediaGate::Paused);
                    core.state = PlaybackState::Paused;
                }
            }
            Command::Stop => self.abandon(),
            Command::Seek {
                position_ms,
                autoplay,
            } => self.begin_seek(position_ms, autoplay),
        }
    }

    /// Track switch protocol: gate to `Draining` so the RT side discards the
    /// old audio, wait (bounded) for the ring to empty, only then open and
    /// push the new track. The state reads `Paused` and the status `switching`
    /// throughout — nothing is playing, truthfully, and the position already
    /// reads zero for the incoming track.
    fn begin_load(&mut self, request: LoadRequest) {
        {
            let mut core = self.shared.core();
            if let Some(feed) = core.feed.as_ref() {
                let played = feed.played_frames();
                feed.set_gate(MediaGate::Draining);
                core.baseline = played;
            }
            core.origin = 0;
            core.state = PlaybackState::Paused;
            core.total_frames = None;
            core.error = None;
            core.load_id = request.id;
            core.switching = true;
        }
        self.track = None;
        // The new track voids a seek in flight or parked: positions do not
        // carry across tracks.
        self.parked_seek = None;
        self.mapped.clear();
        self.mapped_pos = 0;
        if self.ring_drained() {
            self.open_track(request);
        } else {
            let deadline = self.drain_deadline();
            self.wait = Some(WaitState {
                next: DrainNext::Track(request),
                deadline,
            });
        }
    }

    /// Seek protocol: rewrite the position anchor to the target up front —
    /// the draining gate dequeues without advancing `played_frames`, so the
    /// published position reads the target and holds there while the queued
    /// audio leaves — then wait (bounded) for the ring to empty before the
    /// decoder moves. State, phase flags and track length are untouched: a
    /// seek is invisible to the service layer except for the position. A
    /// seek that lands while nothing is loaded, while a switch or a stop
    /// owns the ring, or while a seek is already parked on a reattach, is
    /// dropped as-is. A finish drain or a running seek drain is superseded.
    fn begin_seek(&mut self, position_ms: u32, autoplay: Option<bool>) {
        if self.track.is_none()
            || self.parked.is_some()
            || self.parked_seek.is_some()
            || matches!(
                self.wait.as_ref().map(|wait| &wait.next),
                Some(DrainNext::Track(_) | DrainNext::Idle)
            )
        {
            return;
        }
        let (target, was_playing) = {
            let core = self.shared.core();
            (
                rescale_frames(u64::from(position_ms), 1000, self.processing_rate)
                    .min(core.total_frames.unwrap_or(u64::MAX)),
                core.state == PlaybackState::Playing,
            )
        };
        let target_src = match self.track.as_ref() {
            Some(track) => rescale_frames(target, self.processing_rate, track.src_rate),
            // Checked above; a `None` here cannot survive the precondition.
            None => return,
        };
        let resume = SeekResume {
            target_src,
            target,
            was_playing,
            autoplay,
        };
        {
            let mut core = self.shared.core();
            if let Some(feed) = core.feed.as_ref() {
                feed.set_gate(MediaGate::Draining);
                core.baseline = feed.played_frames();
            }
            core.origin = target;
            core.error = None;
        }
        self.mapped.clear();
        self.mapped_pos = 0;
        // The first queued frame re-anchors `(origin, baseline)` onto the
        // target, the same way a fresh load anchors onto zero.
        self.boundary = Some(target);
        if self.ring_drained() {
            self.complete_seek(resume);
        } else {
            self.wait = Some(WaitState {
                next: DrainNext::Seek(resume),
                deadline: self.drain_deadline(),
            });
        }
    }

    /// Moves the decoder to the seeked position and resumes the track in the
    /// state it had (modulo a play/pause folded into the seek). Preconditions:
    /// the ring is drained and the track still exists.
    fn complete_seek(&mut self, resume: SeekResume) {
        self.wait = None;
        self.parked_seek = None;
        // A stop or a load that landed during the drain already dropped the
        // track; the seek's verdict has nothing left to do.
        let Some(track) = self.track.as_mut() else {
            return;
        };
        // An accurate seek in the source's own frame grid; a failure is a
        // track verdict, the same as the loop rewind's.
        if let Err(error) = track.decoder.seek_frames(resume.target_src) {
            self.fail_with(error);
            return;
        }
        // The new position needs clean filter history, the same as the
        // loop rewind.
        track.resampler.reset();
        track.eof = false;
        // Nothing sounds while the target's prefill queues.
        if let Some(feed) = self.shared.core().feed.as_ref() {
            feed.set_gate(MediaGate::Paused);
        }
        self.boundary = Some(resume.target);
        self.fill(true);
        // The verdict holds the mailbox lock throughout, so a command
        // enqueued since the worker last looked settles here, in order: a
        // waiting stop voids the seeked track, and a waiting play/pause
        // decides the resume exactly like an intent taken during the drain.
        // `pause` and `stop` hold the same lock across their own immediate
        // flip, so each meets this verdict whole.
        let mut slot = self.shared.cmd.lock().unwrap_or_else(|p| p.into_inner());
        if matches!(slot.as_ref(), Some(Command::Stop)) {
            slot.take();
            drop(slot);
            self.abandon();
            return;
        }
        // The newest intent wins: a play/pause still waiting in the mailbox
        // outranks the one folded into the seek when it was placed, and that
        // one outranks the state the track had when the seek began. Nothing
        // survives the verdict un-consumed.
        let autoplay = waiting_autoplay(slot.as_ref())
            .or(resume.autoplay)
            .unwrap_or(resume.was_playing);
        if matches!(slot.as_ref(), Some(Command::Play | Command::Pause)) {
            // Settled here; the worker must not apply it again as a fresh command.
            slot.take();
        }
        let mut core = self.shared.core();
        if core.state == PlaybackState::Failed {
            // The first prefill already failed; `fail_with` told the story
            // and the verdict must not be overwritten.
            return;
        }
        core.state = PlaybackState::Paused;
        // The position anchor already landed at the first queued prefill
        // frame (origin = target), so the gate can open plainly.
        if autoplay && let Some(feed) = core.feed.as_ref() {
            feed.set_gate(MediaGate::Playing);
            core.state = PlaybackState::Playing;
        }
    }

    /// Drops the current track and waits out the ring drain so the gate can
    /// settle to `Idle`. Publishes `Idle` with a zeroed position itself, so
    /// both callers — `stop`'s command and a stop that voided an open —
    /// leave the same status behind; `stop`'s own immediate flip has
    /// normally written it already.
    fn abandon(&mut self) {
        self.wait = None;
        self.parked = None;
        // The stop voids a seek in flight or parked with the track.
        self.parked_seek = None;
        // A load the stop cancelled will never open: nothing is switching.
        self.autoplay_intent = None;
        self.track = None;
        self.mapped.clear();
        self.mapped_pos = 0;
        let drained = self.ring_drained();
        let mut core = self.shared.core();
        if let Some(feed) = core.feed.as_ref() {
            let played = feed.played_frames();
            // The discard is re-asserted even if the caller's stop raced an
            // already-draining switch or a prefill queued after it.
            feed.set_gate(if drained {
                MediaGate::Idle
            } else {
                MediaGate::Draining
            });
            core.origin = 0;
            core.baseline = played;
        }
        core.state = PlaybackState::Idle;
        core.total_frames = None;
        core.error = None;
        core.switching = false;
        drop(core);
        if !drained {
            let deadline = self.drain_deadline();
            self.wait = Some(WaitState {
                next: DrainNext::Idle,
                deadline,
            });
        }
    }

    /// Opens the requested source, builds the pipeline and prefills the ring.
    /// Preconditions: the ring is drained and the gate reads `Paused`/`Idle`.
    fn open_track(&mut self, request: LoadRequest) {
        // A fresh attempt clears an older verdict before it can stick.
        self.shared.core().error = None;
        let opened = match request.open {
            OpenSource::Path(path) => std::fs::File::open(&path)
                .map_err(|err| match err.kind() {
                    io::ErrorKind::NotFound => MediaError::NotFound,
                    _ => MediaError::Io,
                })
                .and_then(|file| Decoder::new(Box::new(file))),
            OpenSource::Memory(source) => Decoder::new(source),
        };
        let decoder = match opened {
            Ok(decoder) => decoder,
            Err(error) => {
                self.fail_with(error);
                return;
            }
        };
        let info = decoder.info();
        let resampler = match Resampler::new(info.sample_rate, self.processing_rate, info.channels)
        {
            Ok(resampler) => resampler,
            // The decoder's output rate passed the probe, so this only fires
            // for the pipeline's own gate; it maps onto the same verdict the
            // probe would have produced.
            Err(_) => {
                self.fail_with(MediaError::Rate);
                return;
            }
        };
        let total = info
            .duration_frames
            .map(|frames| rescale_frames(frames, info.sample_rate, self.processing_rate));
        self.track = Some(Track {
            decoder,
            resampler,
            src_channels: info.channels,
            src_rate: info.sample_rate,
            duration_src: info.duration_frames,
            eof: false,
        });
        {
            // Nothing is published for the new track until the prefill is
            // queued: a stop that lands meanwhile leaves `Idle` standing.
            let core = self.shared.core();
            if let Some(feed) = core.feed.as_ref() {
                feed.set_gate(MediaGate::Paused);
            }
        }
        // A fresh track restarts the position at zero: the anchor lands when
        // the first frame of the prefill reaches the ring.
        self.boundary = Some(0);
        self.fill(true);
        // The verdict holds the mailbox lock throughout, so a command
        // enqueued since the worker last looked — anything that arrived
        // while this source was opening — settles here, in order, instead of
        // being applied one iteration later to a track that already opened:
        // a waiting stop voids the open, and a waiting play/pause (or the
        // autoplay a waiting load already folded one into) decides this
        // track exactly like an intent taken during the switch. `pause` and
        // `stop` hold the same lock across their own immediate flip, so each
        // of them meets this verdict whole: either its command is in the
        // mailbox for it, or its flip finds the track already open.
        let mut slot = self.shared.cmd.lock().unwrap_or_else(|p| p.into_inner());
        if matches!(slot.as_ref(), Some(Command::Stop)) {
            slot.take();
            drop(slot);
            self.abandon();
            return;
        }
        // `unwrap_or` is eager on purpose: an intent taken earlier in this
        // switch never outlives the open.
        let autoplay = waiting_autoplay(slot.as_ref())
            .unwrap_or(self.autoplay_intent.take().unwrap_or(request.autoplay));
        if matches!(slot.as_ref(), Some(Command::Play | Command::Pause)) {
            // Settled here; the worker must not apply it again as a fresh command.
            slot.take();
        }
        let mut core = self.shared.core();
        if core.state == PlaybackState::Failed {
            // The first prefill already failed; `fail_with` told the story
            // and the verdict must not be overwritten.
            return;
        }
        core.total_frames = total;
        core.state = PlaybackState::Paused;
        // The position anchor already landed at the first queued prefill
        // frame (origin 0), so the gate can open plainly.
        if autoplay && let Some(feed) = core.feed.as_ref() {
            feed.set_gate(MediaGate::Playing);
            core.state = PlaybackState::Playing;
        }
        core.switching = false;
    }

    /// Publishes a track-level failure and stops the current span. The gate
    /// goes to `Paused` so the RT side reports silence without counting
    /// underruns against a track that is already gone.
    fn fail_with(&mut self, error: MediaError) {
        self.track = None;
        self.wait = None;
        self.autoplay_intent = None;
        self.parked_seek = None;
        self.mapped.clear();
        self.mapped_pos = 0;
        let mut core = self.shared.core();
        core.state = PlaybackState::Failed;
        core.error = Some(error);
        core.total_frames = None;
        core.switching = false;
        if let Some(feed) = core.feed.as_ref() {
            feed.set_gate(MediaGate::Paused);
        }
    }

    /// Installs a replacement feed and continues at the heard position.
    fn swap_feed(&mut self, feed: MediaFeed, processing_rate: u32) {
        let previous_rate = self.processing_rate;
        let retired;
        let (heard, state) = {
            let mut core = self.shared.core();
            retired = core.feed.replace(feed);
            // The track position the listener had reached on the retired ring.
            // The anchor's origin is part of it: after an earlier swap it is
            // no longer zero, and dropping it would rewind to that swap.
            let played = retired
                .as_ref()
                .map_or(0, |old| old.played_frames().saturating_sub(core.baseline));
            let heard = core.origin.saturating_add(played);
            // The new ring's counter starts at zero, so the anchor moves with
            // the swap, onto the new rate grid. From here on the published
            // position reads the heard value while the track is being seeked
            // and prefilled, instead of briefly claiming a rewind. The resume
            // path below marks the boundary so the pair re-anchors at the
            // first frame queued on the new ring.
            core.origin = rescale_frames(heard, previous_rate, processing_rate);
            core.baseline = 0;
            (heard, core.state)
        };
        // Off the lock: the retired ring is reclaimed together with the plan
        // whose RT half is already gone.
        drop(retired);
        self.processing_rate = processing_rate;
        self.mapped.clear();
        self.mapped_pos = 0;
        // A parked seek needs no separate completion: the anchor already
        // reads the target, so the resume-to-heard-position below seeks the
        // decoder there itself. Dropping the parked state leaves no dangling
        // seek behind.
        self.parked_seek = None;
        // A parked switch outranks resuming: it is the user's newest track
        // request and the fresh ring is empty, so it completes immediately.
        if let Some(request) = self.parked.take() {
            self.open_track(request);
            return;
        }
        if self.track.is_none() {
            // Idle, Finished or Failed: the new feed simply waits.
            let core = self.shared.core();
            if let Some(feed) = core.feed.as_ref() {
                feed.set_gate(MediaGate::Idle);
            }
            return;
        }
        // Seek the live track to the heard position on the new rate grid; the
        // failure is collected and applied after the `track` borrow ends.
        let mut failure = None;
        let mut resume_playing = false;
        {
            let Some(track) = self.track.as_mut() else {
                return;
            };
            match Resampler::new(track.src_rate, processing_rate, track.src_channels) {
                Err(_) => failure = Some(MediaError::Rate),
                Ok(rebuilt) => {
                    // The heard position is in the previous owner's
                    // processed-rate frames; back into the source's own
                    // frame grid before seeking.
                    let target = rescale_frames(heard, previous_rate, track.src_rate);
                    match track.decoder.seek_frames(target) {
                        Err(error) => failure = Some(error),
                        Ok(()) => {
                            // Fresh filter history for the new position; a
                            // stale resampler would smear the seek boundary.
                            track.resampler = rebuilt;
                            track.eof = false;
                            self.shared.core().total_frames = track.duration_src.map(|frames| {
                                rescale_frames(frames, track.src_rate, processing_rate)
                            });
                            resume_playing = state == PlaybackState::Playing;
                        }
                    }
                }
            }
        }
        if let Some(error) = failure {
            self.fail_with(error);
            return;
        }
        // A live track here can only be inside a finish drain (a switch in
        // flight has no track) or a seek drain (voided here: the resume
        // below seeks to the anchor, which already reads the seek's target,
        // so the swap completes the seek itself), and the resumed span must
        // not inherit the wait — otherwise the fresh ring would be declared
        // `Finished` the moment the listener drains it.
        self.wait = None;
        // The resumed track continues at the heard position: the boundary
        // re-anchors `(origin, baseline)` when the first seeked frame is
        // queued, keeping the position continuous across the swap.
        self.boundary = Some(rescale_frames(heard, previous_rate, processing_rate));
        if resume_playing {
            // Prefill first (gate still Idle: silence out, nothing lost),
            // then baseline before gate, per the position contract.
            self.fill(true);
            let mut core = self.shared.core();
            if let Some(feed) = core.feed.as_ref() {
                let baseline = feed.played_frames();
                feed.set_gate(MediaGate::Playing);
                core.baseline = baseline;
            }
        } else {
            let mut core = self.shared.core();
            if let Some(feed) = core.feed.as_ref() {
                feed.set_gate(MediaGate::Paused);
                core.state = PlaybackState::Paused;
            }
            drop(core);
            self.fill(true);
        }
    }

    /// Advances drain waits: completes them when the ring empties, parks
    /// them (without error) when the RT side failed to consume in time.
    fn progress_wait(&mut self) {
        let Some(wait) = self.wait.take() else {
            return;
        };
        if self.ring_drained() {
            match wait.next {
                DrainNext::Track(request) => self.open_track(request),
                DrainNext::Finish => {
                    let mut core = self.shared.core();
                    core.state = PlaybackState::Finished;
                    if let Some(feed) = core.feed.as_ref() {
                        // Settle the gate so an idle RT read stops counting
                        // against a track that is over.
                        feed.set_gate(MediaGate::Idle);
                    }
                    drop(core);
                    self.track = None;
                }
                DrainNext::Idle => {
                    let core = self.shared.core();
                    if let Some(feed) = core.feed.as_ref() {
                        feed.set_gate(MediaGate::Idle);
                    }
                }
                DrainNext::Seek(resume) => self.complete_seek(resume),
            }
            return;
        }
        if Instant::now() < wait.deadline {
            self.wait = Some(wait);
            return;
        }
        // Timed out: the RT side is not consuming (owner swapped away).
        // Hold without pushing and without an error; reattach brings the
        // replacement feed.
        match wait.next {
            DrainNext::Track(request) => self.parked = Some(request),
            DrainNext::Finish => {
                // Keep the undrained tail queued for a later reattach:
                // Paused preserves it and ends the drain.
                let mut core = self.shared.core();
                core.state = PlaybackState::Paused;
                if let Some(feed) = core.feed.as_ref() {
                    feed.set_gate(MediaGate::Paused);
                }
            }
            // Nothing to preserve for a stop; the retired ring keeps the
            // draining gate, which is moot without an RT consumer.
            DrainNext::Idle => {}
            // The seek parks like a switch: the position already reads the
            // target, so nothing visible changes, and the reattach's
            // resume-to-heard-position seeks the decoder there itself.
            DrainNext::Seek(resume) => self.parked_seek = Some(resume),
        }
    }

    /// Decodes, resamples, maps and pushes toward the high watermark. With
    /// `prefill` the loop keeps running in `Paused` (autoplay=false and
    /// reattach); otherwise it only runs while `Playing`.
    fn fill(&mut self, prefill: bool) {
        loop {
            if self.track.is_none() {
                return;
            }
            let out_channels = {
                let core = self.shared.core();
                if !prefill && core.state != PlaybackState::Playing {
                    return;
                }
                let Some(feed) = core.feed.as_ref() else {
                    return;
                };
                let capacity = feed.capacity_frames();
                if capacity - feed.free_frames() >= high_water(capacity) {
                    return;
                }
                feed.channels()
            };
            // Leftover mapped audio first: the ring may have been full when
            // it was converted.
            if self.mapped_pos < self.mapped.len() && !self.push_mapped() {
                return;
            }
            match self.step_track(out_channels, prefill) {
                Ok(true) => return,
                Ok(false) => {}
                Err(error) => {
                    self.fail_with(error);
                    return;
                }
            }
        }
    }

    /// One decode step. Returns `true` when `fill` should stop (watermark is
    /// handled by the caller; this returns true on EOF transitions).
    fn step_track(&mut self, out_channels: usize, prefill: bool) -> Result<bool, MediaError> {
        let Some(track) = self.track.as_mut() else {
            return Ok(true);
        };
        if track.eof {
            let looping = self.shared.core().loop_current;
            if looping {
                track.rewind()?;
                // The restart is a track boundary: the next queued frame
                // re-anchors the position at the track start.
                self.boundary = Some(0);
                return Ok(false);
            }
            if prefill {
                // A paused short track keeps its tail queued; the drain to
                // `Finished` happens after play().
                return Ok(true);
            }
            // Flush the resampler tail so the track's final frames reach the
            // ring before the finish drain starts.
            flush_resampler(track, &mut self.resampled, &mut self.mapped, out_channels);
            // Hand the flushed tail to the ring right away: once the finish
            // wait is armed, `fill` no longer runs, so the tail would
            // otherwise never be pushed. If the ring is exactly full the
            // few-frame tail is dropped — bounded by the kernel length.
            {
                let mut core = self.shared.core();
                if let Some(feed) = core.feed.as_mut() {
                    let played_before = feed.played_frames();
                    let pending_boundary = self.boundary;
                    let channels = feed.channels();
                    let mut pushed = 0usize;
                    while self.mapped_pos < self.mapped.len() {
                        let have = (self.mapped.len() - self.mapped_pos) / channels;
                        let take = feed.free_frames().min(have);
                        if take == 0 {
                            break;
                        }
                        let samples = take * channels;
                        let written = feed.push_interleaved(
                            &self.mapped[self.mapped_pos..self.mapped_pos + samples],
                        );
                        debug_assert_eq!(
                            written, samples,
                            "reserved free space must accept the chunk"
                        );
                        self.mapped_pos += written;
                        pushed += written;
                    }
                    // The boundary anchors with the first flushed frame
                    // actually queued; a dropped tail (ring exactly full)
                    // leaves the position untouched rather than claiming a
                    // restart that never reached the listener.
                    if pushed > 0
                        && let Some(origin) = pending_boundary
                    {
                        core.origin = origin;
                        core.baseline = played_before;
                        self.boundary = None;
                    }
                    if self.mapped_pos == self.mapped.len() {
                        self.mapped.clear();
                        self.mapped_pos = 0;
                    }
                }
            }
            // Inline deadline computation: `drain_deadline(&self)` would
            // conflict with the live `track` borrow.
            let seconds = {
                let core = self.shared.core();
                core.feed.as_ref().map_or(0.0, |feed| {
                    feed.capacity_frames() as f64 / f64::from(self.processing_rate.max(1))
                })
            };
            let deadline =
                Instant::now() + Duration::from_secs_f64(seconds) + Duration::from_millis(250);
            self.wait = Some(WaitState {
                next: DrainNext::Finish,
                deadline,
            });
            return Ok(true);
        }
        self.decoded.clear();
        match track.decoder.next_chunk(&mut self.decoded, DECODE_FRAMES) {
            Err(error) => Err(error),
            Ok(Decoded::Eof) => {
                track.eof = true;
                Ok(false)
            }
            Ok(Decoded::Frames {
                channels,
                sample_rate,
                ..
            }) => {
                if channels != track.src_channels || sample_rate != track.src_rate {
                    // A batch never mixes layouts (the decoder stops at
                    // layout boundaries), so this runs between batches: hand
                    // the old filter history to the ring, then rebuild.
                    flush_resampler(track, &mut self.resampled, &mut self.mapped, out_channels);
                    let rebuilt = Resampler::new(sample_rate, self.processing_rate, channels)
                        .map_err(|_| MediaError::Rate)?;
                    track.src_channels = channels;
                    track.src_rate = sample_rate;
                    track.resampler = rebuilt;
                }
                convert_batch(
                    track,
                    &self.decoded,
                    &mut self.resampled,
                    &mut self.mapped,
                    out_channels,
                );
                Ok(false)
            }
        }
    }

    /// Pushes channel-mapped audio into the ring while it has room. Returns
    /// `true` when `mapped` drained completely.
    fn push_mapped(&mut self) -> bool {
        let mut core = self.shared.core();
        let pending_boundary = self.boundary;
        let Some(feed) = core.feed.as_mut() else {
            // Mid-reattach window: nothing is consumable anyway; the decoder
            // refills from scratch on the new ring.
            self.mapped.clear();
            self.mapped_pos = 0;
            self.boundary = None;
            return true;
        };
        let played_before = feed.played_frames();
        let channels = feed.channels();
        let have = (self.mapped.len() - self.mapped_pos) / channels;
        if have == 0 {
            self.mapped.clear();
            self.mapped_pos = 0;
            return true;
        }
        // One chunk at most: `take` is bounded by the ring's free space, so
        // the push always accepts it whole; anything left over waits for the
        // next fill iteration (the caller re-checks the watermark first).
        let take = feed.free_frames().min(have);
        if take == 0 {
            return false;
        }
        let samples = take * channels;
        let written =
            feed.push_interleaved(&self.mapped[self.mapped_pos..self.mapped_pos + samples]);
        debug_assert_eq!(
            written, samples,
            "reserved free space must accept the chunk"
        );
        self.mapped_pos += written;
        let drained = self.mapped_pos == self.mapped.len();
        if drained {
            self.mapped.clear();
            self.mapped_pos = 0;
        }
        // The pending boundary anchors with the first frame actually queued,
        // using the played counter captured before the push (a push never
        // moves it: only the RT side does).
        if written > 0
            && let Some(origin) = pending_boundary
        {
            core.origin = origin;
            core.baseline = played_before;
            self.boundary = None;
        }
        drained
    }

    fn ring_drained(&self) -> bool {
        let core = self.shared.core();
        core.feed
            .as_ref()
            .is_none_or(|feed| feed.free_frames() == feed.capacity_frames())
    }

    /// The bounded drain wait: at most the ring's worth of audio time plus
    /// 250 ms. Beyond it the RT side is provably gone (owner swapped away).
    fn drain_deadline(&self) -> Instant {
        let seconds = self.shared.core().feed.as_ref().map_or(0.0, |feed| {
            feed.capacity_frames() as f64 / f64::from(self.processing_rate.max(1))
        });
        Instant::now() + Duration::from_secs_f64(seconds) + Duration::from_millis(250)
    }

    /// Decides how the worker sleeps between iterations. The wake/no-wake
    /// verdict itself lives in the pure [`sleep_plan`] function.
    fn sleep_plan(&self) -> SleepPlan {
        let core = self.shared.core();
        let playing_budget = core.feed.as_ref().map_or(PLAY_SLEEP_MIN, |feed| {
            let capacity = feed.capacity_frames();
            let used = capacity - feed.free_frames();
            // Sleep until the listener drains the headroom above the
            // watermark, clamped so command latency stays at a few tens of
            // ms.
            let seconds = used.saturating_sub(high_water(capacity)) as f64
                / f64::from(self.processing_rate.max(1));
            Duration::from_secs_f64(
                seconds.clamp(PLAY_SLEEP_MIN.as_secs_f64(), PLAY_SLEEP_MAX.as_secs_f64()),
            )
        });
        sleep_plan(
            self.wait.is_some(),
            core.state,
            self.track.is_some(),
            playing_budget,
        )
    }
}

/// Resamples one decoded batch in resampler-sized input chunks and appends
/// the channel-mapped result to `mapped`. Free function so `track` and the
/// worker's scratch vectors can borrow disjointly.
fn convert_batch(
    track: &mut Track,
    decoded: &[f32],
    resampled: &mut Vec<f32>,
    mapped: &mut Vec<f32>,
    out_channels: usize,
) {
    let stride = Resampler::MAX_INPUT_FRAMES * track.src_channels;
    for chunk in decoded.chunks(stride.max(1)) {
        resampled.clear();
        track.resampler.process(chunk, resampled);
        if !resampled.is_empty() {
            map_channels(resampled, track.src_channels, out_channels, mapped);
        }
    }
}

/// Hands the resampler's retained history (its kernel tail) to the ring.
fn flush_resampler(
    track: &mut Track,
    resampled: &mut Vec<f32>,
    mapped: &mut Vec<f32>,
    out_channels: usize,
) {
    resampled.clear();
    let flushed = track.resampler.flush(resampled);
    if flushed > 0 {
        map_channels(resampled, track.src_channels, out_channels, mapped);
    }
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
