//! Native workers park before activation. The master borrows Engine during the
//! unwind boundary, then returns it through a control-only handoff after Stop.
use super::{
    absence::RuntimeAbsenceReport,
    observations::{Counters, ProfessionalObservations, ProfessionalStreamObservation},
    recovery::RecoveryTicket,
};
use crate::bridge::{CaptureWriteClock, refill, unsupported};
use crate::native::{NativeStream, NativeStreamInfo, StereoFrame};
use crate::negotiation::{MAX_BUFFER_FRAMES, MAX_CHANNELS, MAX_SAMPLE_RATE_HZ, MIN_SAMPLE_RATE_HZ};
use crate::resample::StereoResampler;
use crate::servo::FollowerServo;
use crate::virtual_owner::VirtualResourceSession;
use moiren_core::graph::NodeId;
use moiren_engine::{
    compiler::CompiledBindings,
    host::{
        AttachFailure, BackendError, BackendOwner, CancellationToken, OwnerReturn, OwnerStatus,
        OwnerTimeline, PreparedTransport, UnavailableKind, UnsupportedKind,
    },
    runtime::Engine,
    sample::ProcessingSample,
};
use rtrb::{Consumer, Producer};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

#[cfg(windows)]
#[path = "owner/fallback.rs"]
pub(super) mod fallback;
#[cfg(test)]
#[path = "owner/idle_tests.rs"]
mod idle_tests;
#[cfg(test)]
#[path = "owner/lifecycle_tests.rs"]
mod lifecycle_tests;

/// How often the bounded join re-checks worker completion.
const TEARDOWN_POLL_SLICE: Duration = Duration::from_millis(5);

/// Tests use a shorter-but-generous bound: small enough that an abandoned
/// worker costs seconds, large enough that the shadow harness's deliberate
/// teardown pauses (ordering choreography released by the next supervisor
/// poll) are never falsely abandoned under CI load.
fn teardown_deadline() -> Duration {
    if cfg!(test) {
        Duration::from_secs(1)
    } else {
        crate::NATIVE_TEARDOWN_DEADLINE
    }
}

/// Transport-level cap over the whole serial teardown sequence (issue #105):
/// per-worker joins alone could stretch Stop, re-apply and app exit to
/// groups × per-worker deadline. The cap is deliberately a multiple of the
/// per-worker deadline: healthy teardowns finish in milliseconds, and a few
/// slow-but-alive drivers each finishing just inside their own deadline
/// never reach it — only a transport with several *simultaneously* wedged
/// drivers does, at which point the remaining workers are abandoned exactly
/// like a single wedged one (fenced + detached, their late tails unwinding
/// on their own threads).
fn teardown_budget() -> Duration {
    teardown_deadline().saturating_mul(4)
}

pub(super) trait AuxiliaryOwner: Send {
    fn activate(&self) -> Result<(), BackendError>;
    fn cancel(&self);
    fn running(&self) -> bool;
    fn finished(&self) -> bool;
    fn status(&self) -> OwnerStatus {
        if self.finished() {
            OwnerStatus::Failed(BackendError::ResourceUnavailable {
                kind: UnavailableKind::OwnerStopped,
                detail: "process capture stopped".into(),
            })
        } else if self.running() {
            OwnerStatus::Running
        } else {
            OwnerStatus::Starting
        }
    }
    /// Wind the auxiliary down, waiting at most until `deadline`; a driver-
    /// backed auxiliary abandons its worker past the deadline instead of
    /// parking the cleanup lane. Software-cooperative auxiliaries may ignore
    /// the deadline.
    fn join(&mut self, deadline: Instant) -> Result<(), BackendError>;
}

pub(super) type StreamFactory =
    Box<dyn FnOnce() -> Result<Box<dyn NativeStream>, BackendError> + Send>;

#[derive(Default)]
pub(super) struct RunState {
    stop: AtomicBool,
    active: AtomicBool,
    gate: Condvar,
    mutex: Mutex<()>,
    failure: Mutex<Option<Failure>>,
    #[cfg(windows)]
    fallback: std::sync::OnceLock<fallback::Fallback>,
}
struct Failure {
    error: BackendError,
    recovery: Option<RecoveryTicket>,
}
impl RunState {
    pub fn cancel(&self) {
        let _guard = self.mutex.lock().unwrap_or_else(|p| p.into_inner());
        self.stop.store(true, Ordering::Release);
        #[cfg(windows)]
        if let Some(fallback) = self.fallback.get() {
            fallback.stop();
        }
        self.gate.notify_all();
    }
    fn fail(&self, error: BackendError) {
        self.record_failure(error, None);
    }
    fn record_failure(&self, error: BackendError, recovery: Option<RecoveryTicket>) {
        let mut failure = self.failure.lock().unwrap_or_else(|p| p.into_inner());
        // Another stream's terminal fault must not be hidden by a recoverable
        // ASIO candidate. A panic also dominates terminal faults from other
        // workers/auxiliaries, regardless of their completion order.
        if failure.as_ref().is_none_or(|old| {
            error == BackendError::WorkerPanicked || (old.recovery.is_some() && recovery.is_none())
        }) {
            *failure = Some(Failure { error, recovery });
        }
        drop(failure);
        self.cancel();
    }
    /// One worker's activation wait. `fence` is that worker's own abandonment
    /// flag: a fenced worker must never activate on the shared gate even if
    /// its handshake slipped into the channel buffer just before the prepare
    /// side stopped waiting (issue #105 per-worker fence).
    fn await_activation(&self, fence: &AtomicBool) -> bool {
        let guard = self.mutex.lock().unwrap_or_else(|p| p.into_inner());
        let _guard = self
            .gate
            .wait_while(guard, |_| {
                !self.stop.load(Ordering::Acquire)
                    && !self.active.load(Ordering::Acquire)
                    && !fence.load(Ordering::Acquire)
            })
            .unwrap_or_else(|p| p.into_inner());
        !self.stop.load(Ordering::Acquire) && !fence.load(Ordering::Acquire)
    }
    /// Wake every parked worker without changing stop/active. Abandonment
    /// pokes the gate so a fenced worker re-evaluates its own flag.
    fn poke(&self) {
        let _guard = self.mutex.lock().unwrap_or_else(|p| p.into_inner());
        self.gate.notify_all();
    }
    fn activate(&self) -> Result<(), BackendError> {
        // Serialize the predicate change with wait_while to avoid a lost wake.
        let _guard = self.mutex.lock().unwrap_or_else(|p| p.into_inner());
        if self.stop.load(Ordering::Acquire) {
            return Err(BackendError::Cancelled);
        }
        if self.active.swap(true, Ordering::AcqRel) {
            return Err(unsupported(
                UnsupportedKind::InvalidRequest,
                "professional owner was already activated",
            ));
        }
        self.gate.notify_all();
        Ok(())
    }
}

pub(super) struct EngineSlot<S: ProcessingSample> {
    value: Mutex<Option<Engine<S>>>,
}
impl<S: ProcessingSample> Default for EngineSlot<S> {
    fn default() -> Self {
        Self {
            value: Mutex::new(None),
        }
    }
}
impl<S: ProcessingSample> EngineSlot<S> {
    fn take(&self) -> Option<Engine<S>> {
        self.value.lock().unwrap_or_else(|p| p.into_inner()).take()
    }
    fn put(&self, engine: Engine<S>) {
        *self.value.lock().unwrap_or_else(|p| p.into_inner()) = Some(engine);
    }
}

#[derive(Default)]
pub(super) struct Timeline {
    sequence: AtomicU64,
    epoch: AtomicU64,
    revision: AtomicU64,
    frame: AtomicU64,
}
impl Timeline {
    fn publish<S: ProcessingSample>(&self, engine: &Engine<S>) {
        self.sequence.fetch_add(1, Ordering::SeqCst);
        self.epoch.store(engine.epoch(), Ordering::SeqCst);
        self.revision.store(engine.revision(), Ordering::SeqCst);
        self.frame.store(engine.timeline(), Ordering::SeqCst);
        self.sequence.fetch_add(1, Ordering::SeqCst);
    }
    fn snapshot(&self) -> Option<OwnerTimeline> {
        let seq = self.sequence.load(Ordering::SeqCst);
        if !seq.is_multiple_of(2) {
            return None;
        }
        let snapshot = OwnerTimeline {
            epoch: self.epoch.load(Ordering::SeqCst),
            revision: self.revision.load(Ordering::SeqCst),
            frame: self.frame.load(Ordering::SeqCst),
        };
        (seq == self.sequence.load(Ordering::SeqCst)).then_some(snapshot)
    }
}

pub(super) struct Worker {
    handle: Option<JoinHandle<()>>,
    started: Arc<AtomicBool>,
    /// This worker's own abandonment flag: shared with the open-phase
    /// [`Opening`] and re-armed at teardown, so a worker whose driver call
    /// wedged past the teardown deadline can never record a failure or spend
    /// a recovery ticket afterwards (issue #105 teardown bound).
    fence: Arc<AtomicBool>,
}
impl Worker {
    /// Wait for the worker's teardown until `deadline`, then abandon it: a
    /// wedged `stop()`/`release()`/drop must not park the cleanup lane — and
    /// with it Stop, re-apply, and app exit — forever. Abandonment fences the
    /// worker's late tail (failure recording, recovery) and detaches the
    /// thread; whatever the driver call eventually returns unwinds on that
    /// same thread.
    fn join_within(&mut self, deadline: Instant) -> Result<(), BackendError> {
        loop {
            match self.handle.as_ref() {
                // Already joined or abandoned in a previous cleanup pass.
                None => return Ok(()),
                Some(handle) if handle.is_finished() => break,
                Some(_) => {}
            }
            if Instant::now() >= deadline {
                self.abandon();
                return Err(BackendError::ResourceUnavailable {
                    kind: UnavailableKind::Timeout,
                    detail: "native worker did not finish teardown within its deadline".into(),
                });
            }
            thread::sleep(TEARDOWN_POLL_SLICE);
        }
        self.handle
            .take()
            .expect("worker handle retained until the join")
            .join()
            .map_err(|_| BackendError::WorkerPanicked)?;
        Ok(())
    }
    /// Fence and detach. The late tail still unwinds on the worker thread —
    /// its stream releases there — but records nothing into shared state.
    fn abandon(&mut self) {
        self.fence.store(true, Ordering::Release);
        self.handle = None;
    }
}

pub(super) struct WorkerRequest<S: ProcessingSample> {
    pub factory: StreamFactory,
    pub capture: Option<Producer<StereoFrame>>,
    pub capture_clock: Option<Arc<CaptureWriteClock>>,
    pub render: Option<Consumer<StereoFrame>>,
    pub counters: Arc<Counters>,
    pub state: Arc<RunState>,
    pub slot: Arc<EngineSlot<S>>,
    pub timeline: Arc<Timeline>,
    pub engine_rate: u32,
    pub capacity: usize,
    pub master: bool,
    pub recovery: Option<RecoveryTicket>,
    /// Marks this worker's endpoints when its stream dies of an absence-class
    /// error, before allowing the return watch to reopen them.
    pub absence: Option<RuntimeAbsenceReport>,
}

/// A spawned worker whose open handshake has not settled yet. The prepare
/// side polls [`Opening::settle`]; dropping an unaccepted handshake fences
/// the worker individually and detaches
/// the thread — a hung OS call must never be joined (issue #105).
pub(super) struct Opening {
    worker: Option<Worker>,
    state: Arc<RunState>,
    receiver: mpsc::Receiver<Result<NativeStreamInfo, BackendError>>,
}

impl Opening {
    /// Poll the handshake for at most `wait`. `None` means the open is still
    /// unsettled; a settled failure is reported, never recorded into the
    /// shared run state (the collector owns cross-group cancellation).
    pub(super) fn settle(
        &mut self,
        wait: Duration,
    ) -> Option<Result<NativeStreamInfo, BackendError>> {
        match self.receiver.recv_timeout(wait) {
            Ok(result) => Some(result),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            // The worker body always sends before exiting; a disconnect
            // without a message means it panicked before the catch_unwind
            // report could be written.
            Err(mpsc::RecvTimeoutError::Disconnected) => Some(Err(BackendError::WorkerPanicked)),
        }
    }
    pub(super) fn into_worker(mut self) -> Worker {
        self.worker.take().expect("open worker is still owned")
    }
}

impl Drop for Opening {
    fn drop(&mut self) {
        if let Some(worker) = &mut self.worker {
            worker.abandon();
            self.state.poke();
        }
    }
}

/// Startup allocates buffers and negotiates native metadata before returning.
/// The wait is bounded by `deadline`: a hung open abandons its worker instead
/// of blocking Stop, graph edits, and app exit on a driver call that may take
/// minutes to return (issue #105).
///
/// Convenience wrapper for single-group callers (the owner-level test
/// fixtures and the rt-check shadow harness); production prepares collect
/// groups concurrently through [`start_worker`].
#[cfg(test)]
pub(super) fn spawn<S: ProcessingSample>(
    request: WorkerRequest<S>,
    cancel: &CancellationToken,
    deadline: Duration,
) -> Result<(Worker, NativeStreamInfo), BackendError> {
    let state = request.state.clone();
    let mut opening = start_worker(request)?;
    let mut remaining = deadline;
    loop {
        if cancel.is_cancelled() {
            drop(opening);
            return Err(BackendError::Cancelled);
        }
        let slice = remaining.min(Duration::from_millis(20));
        let started = Instant::now();
        match opening.settle(slice) {
            Some(Ok(info)) => return Ok((opening.into_worker(), info)),
            Some(Err(error)) => {
                // Mirror the settled-failure fencing of the old serial path:
                // the worker itself has returned; cancel wakes any siblings.
                state.cancel();
                drop(opening);
                return Err(error);
            }
            None => {
                remaining = remaining.saturating_sub(started.elapsed());
                if remaining.is_zero() {
                    drop(opening);
                    return Err(BackendError::ResourceUnavailable {
                        kind: UnavailableKind::Timeout,
                        detail: "native open timed out".into(),
                    });
                }
            }
        }
    }
}

fn worker_name(master: bool) -> &'static str {
    if master {
        "moiren-professional-master"
    } else {
        "moiren-professional-device"
    }
}

/// Spawn one worker thread and return its unsettled handshake immediately;
/// callers collect concurrently so total startup latency is the maximum of
/// the group deadlines instead of their sum (issue #105).
pub(super) fn start_worker<S: ProcessingSample>(
    request: WorkerRequest<S>,
) -> Result<Opening, BackendError> {
    let (tx, rx) = mpsc::sync_channel(1);
    let fence = Arc::new(AtomicBool::new(false));
    let started = Arc::new(AtomicBool::new(false));
    let worker_started = started.clone();
    let state = request.state.clone();
    let panic_state = state.clone();
    let worker_fence = fence.clone();
    let name = worker_name(request.master);
    // The registry row is created here on the spawning control thread; the
    // worker's only registry action is the `enter` below — one syscall and
    // one relaxed store on the realtime thread (see `moiren_engine::threads`).
    let thread_guard =
        moiren_engine::threads::register_thread(name, moiren_engine::threads::ThreadClass::Rt);
    let handle = thread::Builder::new()
        .name(name.to_owned())
        .spawn(move || {
            thread_guard.enter();
            log::debug!(
                target: "moiren::audio::professional",
                "native worker started: master={}",
                request.master,
            );
            let mut prepared = false;
            let result = catch_unwind(AssertUnwindSafe(|| {
                native_owner(request, &tx, &worker_started, &worker_fence, &mut prepared)
            }));
            if result.is_err() {
                if !prepared {
                    let _ = tx.send(Err(BackendError::WorkerPanicked));
                }
                // An abandoned worker is no longer this transport's concern:
                // a late panic must not poison a session that already moved
                // on without the stream.
                if prepared && !worker_fence.load(Ordering::Acquire) {
                    panic_state.fail(BackendError::WorkerPanicked);
                }
            }
        })
        .map_err(|e| BackendError::Failed(e.to_string()))?;
    Ok(Opening {
        worker: Some(Worker {
            handle: Some(handle),
            started,
            fence: fence.clone(),
        }),
        state,
        receiver: rx,
    })
}

#[allow(clippy::too_many_arguments)]
fn native_owner<S: ProcessingSample>(
    mut request: WorkerRequest<S>,
    sender: &mpsc::SyncSender<Result<NativeStreamInfo, BackendError>>,
    started: &AtomicBool,
    fence: &AtomicBool,
    prepared: &mut bool,
) {
    // Match the physical and virtual paths' scheduling class: this thread
    // paces exclusive native deadlines. Registration failure is non-fatal.
    #[cfg(windows)]
    let _mmcss = crate::win32_raii::Mmcss::audio();
    let native = (request.factory)();
    let mut stream = match native {
        Ok(stream) => stream,
        Err(error) => {
            let _ = sender.send(Err(error));
            return;
        }
    };
    if fence.load(Ordering::Acquire) {
        // The open outlived its deadline while blocked in the driver: the
        // prepare side already degraded this endpoint. Release the stream
        // here — COM and exclusive pins unwind on this, their own, thread —
        // and leave the shared run state untouched.
        return;
    }
    let info = stream.info();
    request
        .counters
        .publish_native(stream.stats(), stream.driver_latency());
    log::debug!(
        target: "moiren::audio::professional",
        "native stream negotiated: master={} rate={} format={:?} channels={} buffer_frames={}",
        request.master,
        info.sample_rate,
        info.format,
        info.channels,
        info.buffer_frames,
    );
    if !(MIN_SAMPLE_RATE_HZ..=MAX_SAMPLE_RATE_HZ).contains(&info.sample_rate)
        || info.buffer_frames == 0
        || info.buffer_frames > MAX_BUFFER_FRAMES
        || info.channels == 0
        || info.channels > MAX_CHANNELS
    {
        let _ = sender.send(Err(unsupported(
            UnsupportedKind::DriverContract,
            "native stream returned invalid metadata",
        )));
        return;
    }
    let mut pump = match Pump::new(
        request.capture.take(),
        request.capture_clock.take(),
        request.render.take(),
        info,
        request.engine_rate,
        request.capacity,
        request.counters.clone(),
        request.master,
    ) {
        Ok(pump) => pump,
        Err(error) => {
            let _ = sender.send(Err(error));
            return;
        }
    };
    if sender.send(Ok(info)).is_err() {
        return;
    }
    *prepared = true;
    if !request.state.await_activation(fence) {
        return;
    }
    if fence.load(Ordering::Acquire) {
        // Abandonment raced the activation wake: this worker must not take
        // the Engine or speak for a transport that already replaced it.
        return;
    }
    let mut engine = if request.master {
        request.slot.take()
    } else {
        None
    };
    if request.master && engine.is_none() {
        request.state.fail(BackendError::Failed(
            "master activated without Engine".into(),
        ));
        return;
    }
    // Engine is outside this closure: processor/native panics cannot unwind it.
    let result = catch_unwind(AssertUnwindSafe(|| -> Result<(), BackendError> {
        // Activation authorizes native start even when the master has no PCM.
        // The follower pump supplies silence without advancing Engine.
        stream.start()?;
        // UNPROVEN INVARIANT (audit X11): this log site executes on the
        // audio thread after native start. The rt-check instrumentation
        // pins zero allocation on the normal pump path, not the logging
        // layer — log formatting may allocate. It stays for its diagnostic
        // value (the transport is dying or starting, never mid-block);
        // reviews must not cite it as proven allocation-free.
        log::debug!(
            target: "moiren::audio::professional",
            "native stream started: master={}",
            request.master,
        );
        started.store(true, Ordering::Release);
        while !request.state.stop.load(Ordering::Acquire) {
            // Zero transfers and wait timeouts describe supply/demand, not
            // resource health. Only explicit native errors retire this owner.
            pump.cycle(&mut *stream, engine.as_mut(), &request.timeline)?;
            // Waiting belongs to the native owner, outside Engine::render.
            stream.wait(Duration::from_millis(10))?;
            request
                .counters
                .publish_native(stream.stats(), stream.driver_latency());
        }
        Ok(())
    }));
    let lost_stream = request.absence.is_some()
        && matches!(&result, Ok(Err(BackendError::ResourceAbsent { .. })));
    // Native Start is the final device admission step. Before the first PCM
    // transfer its failure affects only this group's preallocated boundaries.
    #[cfg(windows)]
    let rejected_start = request.absence.is_some()
        && !started.load(Ordering::Acquire)
        && matches!(&result, Ok(Err(error)) if *error != BackendError::WorkerPanicked && *error != BackendError::Cancelled)
        && !lost_stream;
    #[cfg(not(windows))]
    let rejected_start = false;
    #[cfg(windows)]
    if rejected_start && let Ok(Err(error)) = &result {
        request.counters.reject_start(error.clone());
    }
    if lost_stream || rejected_start {
        request.counters.mark_native_absent();
        if !request.master {
            started.store(true, Ordering::Release);
        }
    }
    #[cfg(windows)]
    let fallback_started = if request.master
        && (lost_stream || rejected_start)
        && !fence.load(Ordering::Acquire)
        && !request.state.stop.load(Ordering::Acquire)
        && let Some(fallback) = request.state.fallback.get()
        && let Some(engine) = engine.take()
    {
        // Release the same Engine to QPC before apartment-local driver teardown.
        // A wedged release must not hold the graph or its healthy followers.
        request.slot.put(engine);
        match fallback.activate() {
            Ok(()) => {
                started.store(true, Ordering::Release);
                true
            }
            Err(error) => {
                request.state.fail(error);
                false
            }
        }
    } else {
        false
    };
    #[cfg(not(windows))]
    let fallback_started = false;
    // Return the complete runtime before any worker-local teardown: the
    // host alone retires/drops its processors, and a wedged stop()/release()
    // below must not hold the runtime hostage past the teardown deadline
    // (issue #105). `stream.stop()` touches no engine state, so moving the
    // handoff ahead of it keeps every guarantee the old ordering made.
    if let Some(engine) = engine {
        request.slot.put(engine);
    }
    let stopped = catch_unwind(AssertUnwindSafe(|| stream.stop()));
    let notification = catch_unwind(AssertUnwindSafe(|| {
        request
            .counters
            .publish_native(stream.stats(), stream.driver_latency());
        stream.recovery_request()
    }));
    let recoverable = matches!(&result, Ok(Err(error)) if *error != BackendError::WorkerPanicked)
        && matches!(&stopped, Ok(Ok(())))
        && matches!(&notification, Ok(Some(_)));
    let released = catch_unwind(AssertUnwindSafe(|| stream.release()));
    // Final Drop releases the apartment/lease as well as the IASIO reference.
    // No replacement may open until both release and destruction have finished.
    let dropped = catch_unwind(AssertUnwindSafe(|| drop(stream)));
    // Do not swallow an ASIO reset or a cleanup failure just because Start
    // also failed. These still follow the owner's runtime recovery policy.
    let clean_start_rejection = rejected_start
        && matches!(&stopped, Ok(Ok(())))
        && matches!(&notification, Ok(None))
        && matches!(&released, Ok(Ok(())))
        && dropped.is_ok();
    let recovery = (recoverable && matches!(&released, Ok(Ok(()))) && dropped.is_ok())
        .then_some(request.recovery)
        .flatten();
    let mut failure = None;
    for (phase, outcome) in [
        ("run", result.unwrap_or(Err(BackendError::WorkerPanicked))),
        ("stop", stopped.unwrap_or(Err(BackendError::WorkerPanicked))),
        (
            "observation",
            notification
                .map(|_| ())
                .map_err(|_| BackendError::WorkerPanicked),
        ),
        (
            "release",
            released.unwrap_or(Err(BackendError::WorkerPanicked)),
        ),
        ("drop", dropped.map_err(|_| BackendError::WorkerPanicked)),
    ] {
        if let Err(error) = outcome {
            // Keep every concrete terminal diagnostic even when a later cleanup
            // error wins. No non-panic error may ever downgrade WorkerPanicked.
            log::error!(
                target: "moiren::audio::professional",
                "native {phase} failed: master={} error={error:?}",
                request.master,
            );
            if failure.as_ref().is_none_or(|previous| {
                *previous != BackendError::WorkerPanicked
                    && !matches!(error, BackendError::ResourceAbsent { .. })
            }) {
                failure = Some(error);
            }
        }
    }
    log::debug!(
        target: "moiren::audio::professional",
        "native stream stopped: master={} failure={:?} abandoned={}",
        request.master,
        failure,
        fence.load(Ordering::Acquire),
    );
    if clean_start_rejection && (!request.master || fallback_started) {
        return;
    }
    if let Some(error) = failure {
        // This is only a candidate: another worker's Stop/Drop or auxiliary
        // Join can still make the entire transport terminal during retirement.
        // A worker abandoned at the teardown deadline reports nothing: the
        // transport already moved on, and the cleanup lane recorded the
        // abandonment fault itself.
        if !fence.load(Ordering::Acquire) {
            if matches!(error, BackendError::ResourceAbsent { .. })
                && let Some(absence) = &request.absence
            {
                absence.report();
                if lost_stream && (!request.master || fallback_started) {
                    request.counters.finish_native_absence();
                    return;
                }
            }
            request.state.record_failure(error, recovery);
        }
    }
}

/// Whether the closed window's worst block exceeded one block's audio time:
/// the render schedule was at risk in that window. Pure so the threshold
/// math is testable without a second of audio.
pub(super) fn window_over_budget(
    window_peak_100ns: u64,
    block_frames: usize,
    engine_rate: u32,
) -> bool {
    let block_100ns = (block_frames as u64) * 10_000_000 / u64::from(engine_rate);
    window_peak_100ns > block_100ns
}

pub(super) struct Pump {
    capture: Option<Producer<StereoFrame>>,
    capture_clock: Option<Arc<CaptureWriteClock>>,
    capture_frames: u64,
    qpc: Option<crate::latency::QpcClock>,
    render: Option<Consumer<StereoFrame>>,
    src: Option<StereoResampler>,
    input: Box<[StereoFrame]>,
    output: Box<[StereoFrame]>,
    pending: usize,
    offset: usize,
    counters: Arc<Counters>,
    master: bool,
    engine_rate: u32,
    /// DSP-load windowing state on the audio thread: blocks rendered and the
    /// worst block's render time since the last completed window was
    /// published into the counters. No reader writes these.
    window_blocks: usize,
    window_peak: u64,
    servo: FollowerServo,
    max_engine_frames: usize,
}
impl Pump {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        capture: Option<Producer<StereoFrame>>,
        capture_clock: Option<Arc<CaptureWriteClock>>,
        render: Option<Consumer<StereoFrame>>,
        info: NativeStreamInfo,
        engine_rate: u32,
        capacity: usize,
        counters: Arc<Counters>,
        master: bool,
    ) -> Result<Self, BackendError> {
        let src = if render.is_some() {
            Some(
                StereoResampler::new(engine_rate, info.sample_rate, capacity)
                    .map_err(|error| unsupported(UnsupportedKind::BoundaryLayout, error))?,
            )
        } else {
            None
        };
        // The servo targets two native periods in engine-rate frames; this
        // watermark is a drift target, never a condition for native start.
        let period_frames = (u64::from(info.buffer_frames) * u64::from(engine_rate)
            / u64::from(info.sample_rate)) as usize;
        // QPC stamps the capture clock and times the master's Engine renders.
        let qpc = (capture.is_some() || master)
            .then(crate::latency::QpcClock::new)
            .flatten();
        Ok(Self {
            capture,
            capture_clock,
            capture_frames: 0,
            qpc,
            render,
            src,
            input: vec![[0.0; 2]; info.buffer_frames as usize].into_boxed_slice(),
            output: vec![[0.0; 2]; info.buffer_frames as usize].into_boxed_slice(),
            pending: 0,
            offset: 0,
            counters,
            master,
            engine_rate,
            window_blocks: 0,
            window_peak: 0,
            servo: FollowerServo::new(FollowerServo::start_target(period_frames, capacity)),
            max_engine_frames: (u64::from(info.buffer_frames) * u64::from(engine_rate))
                .div_ceil(u64::from(info.sample_rate)) as usize
                + 64,
        })
    }
    /// One pump cycle.
    ///
    /// UNPROVEN INVARIANT (audit X11): the fault returns inside this cycle
    /// (`unsupported(...)` at the capture/render guard rails, the
    /// `e.to_string()` render-failure mapping) allocate while building
    /// their error strings, on this audio thread. rt-check pins zero
    /// allocation on the *normal* path only; these branches run when the
    /// stream is already failing and keep their diagnostics. Reviews must
    /// not cite them as proven allocation-free.
    pub(super) fn cycle<S: ProcessingSample>(
        &mut self,
        native: &mut dyn NativeStream,
        mut engine: Option<&mut Engine<S>>,
        timeline: &Timeline,
    ) -> Result<bool, BackendError> {
        let mut progress = false;
        if let Some(tx) = &mut self.capture {
            // Snapshot-sized work: a perpetually busy capture cannot starve output.
            let mut captured = 0usize;
            let mut overflowed = false;
            for _ in 0..4 {
                let frames = native.read(&mut self.input)?;
                if frames > self.input.len() {
                    return Err(unsupported(
                        UnsupportedKind::BufferShape,
                        "native capture exceeded its destination",
                    ));
                }
                if frames == 0 {
                    break;
                }
                progress = true;
                captured += frames;
                let accepted = frames.min(tx.slots());
                for &frame in &self.input[..accepted] {
                    let _ = tx.push(frame);
                }
                if frames > accepted {
                    overflowed = true;
                    self.counters
                        .dropped
                        .fetch_add((frames - accepted) as u64, Ordering::Relaxed);
                }
            }
            // One XRUN per cycle no matter how many packets it lost: a
            // sustained overflow is one continuous event per wake, and the
            // dropped-frame total carries its size.
            if overflowed {
                self.counters.xruns.fetch_add(1, Ordering::Relaxed);
            }
            if captured > 0 {
                // One stamp per wake carries the capture/QPC slope; dropped
                // frames stay part of the position so the rate stays honest.
                self.capture_frames += captured as u64;
                if let Some(now) = self.qpc.as_ref().and_then(|clock| clock.now())
                    && let Some(clock) = &self.capture_clock
                {
                    clock.publish(self.capture_frames, now);
                }
            }
        }
        if let (Some(rx), Some(src)) = (&mut self.render, &mut self.src) {
            if self.pending == self.offset {
                self.pending = 0;
                self.offset = 0;
                let mut rendered = 0usize;
                if !self.master {
                    let queued = rx.slots() + src.queued_frames();
                    src.set_correction_ppm(self.servo.observe(queued));
                }
                while self.pending < self.output.len() {
                    refill(src, rx);
                    let count = src.produce(&mut self.output[self.pending..]);
                    self.pending += count;
                    if self.pending == self.output.len() {
                        break;
                    }
                    if self.master {
                        let engine = engine.as_mut().ok_or_else(|| {
                            unsupported(UnsupportedKind::InvalidRequest, "master has no Engine")
                        })?;
                        let block = engine.config().max_block_frames;
                        if rendered > self.max_engine_frames + block {
                            return Err(unsupported(
                                UnsupportedKind::DriverContract,
                                "Engine did not produce its prepared master sink",
                            ));
                        }
                        // DSP-load accounting: two QPC reads and relaxed
                        // atomics per block — no allocation, no blocking, no
                        // clock domain beyond QPC itself.
                        let began = self.qpc.as_ref().and_then(|clock| clock.now());
                        engine
                            .render(block)
                            .map_err(|e| BackendError::Failed(e.to_string()))?;
                        if let Some(spent) = began
                            .zip(self.qpc.as_ref().and_then(|clock| clock.now()))
                            .map(|(began, ended)| ended.saturating_sub(began))
                        {
                            self.counters
                                .render_ticks
                                .fetch_add(spent, Ordering::Relaxed);
                            self.window_peak = self.window_peak.max(spent);
                        }
                        self.counters.blocks.fetch_add(1, Ordering::Relaxed);
                        self.window_blocks += 1;
                        // One second of audio completes the window; its worst
                        // block becomes the published peak and the next
                        // window starts fresh.
                        let window = (self.engine_rate as usize / block.max(1)).max(1);
                        if self.window_blocks >= window {
                            self.counters
                                .render_peak_ticks
                                .store(self.window_peak, Ordering::Relaxed);
                            // Over-budget probe: the window's worst block
                            // exceeded one block's audio time, so the render
                            // schedule was at risk. One relaxed add per closed
                            // window — no allocation, no lock, no syscall.
                            if window_over_budget(self.window_peak, block, self.engine_rate) {
                                self.counters.over_budget.fetch_add(1, Ordering::Relaxed);
                            }
                            self.window_blocks = 0;
                            self.window_peak = 0;
                        }
                        rendered += block;
                        timeline.publish(engine);
                    } else {
                        // Followers run only from queued master output and never
                        // advance Engine's timeline to mask a queue shortfall.
                        let missing = self.output.len() - self.pending;
                        self.output[self.pending..].fill([0.0; 2]);
                        self.counters
                            .silent
                            .fetch_add(missing as u64, Ordering::Relaxed);
                        self.counters.xruns.fetch_add(1, Ordering::Relaxed);
                        self.pending = self.output.len();
                    }
                }
            }
            let written = native.write(&self.output[self.offset..self.pending])?;
            if written > self.pending - self.offset {
                return Err(unsupported(
                    UnsupportedKind::BufferShape,
                    "native render consumed beyond its source",
                ));
            }
            self.offset += written;
            progress |= written > 0;
        }
        Ok(progress)
    }
}

pub(super) struct Transport<S: ProcessingSample> {
    pub workers: Vec<Worker>,
    #[cfg(windows)]
    standby: Option<Worker>,
    pub auxiliaries: Vec<Box<dyn AuxiliaryOwner>>,
    pub state: Arc<RunState>,
    pub slot: Arc<EngineSlot<S>>,
    pub timeline: Arc<Timeline>,
    pub sinks: Vec<NodeId>,
    pub observations: ProfessionalObservations,
    pub streams: Vec<(ProfessionalStreamObservation, Arc<Counters>)>,
    pub generation: u64,
}
impl<S: ProcessingSample> Transport<S> {
    pub fn new(generation: u64, observations: ProfessionalObservations) -> Self {
        Self {
            workers: Vec::new(),
            #[cfg(windows)]
            standby: None,
            auxiliaries: Vec::new(),
            state: Arc::default(),
            slot: Arc::default(),
            timeline: Arc::default(),
            sinks: Vec::new(),
            observations,
            streams: Vec::new(),
            generation,
        }
    }
    /// Reuse native capture retirement without attaching or creating an Engine.
    pub fn into_follower(
        self: Box<Self>,
        cancellation: CancellationToken,
    ) -> Result<Box<dyn VirtualResourceSession>, BackendError> {
        if !self.sinks.is_empty() {
            return Err(unsupported(
                UnsupportedKind::InvalidRequest,
                "render transports cannot become capture followers",
            ));
        }
        let state = self.state.clone();
        cancellation.on_cancel(move || state.cancel())?;
        Ok(Box::new(FollowerOwner {
            transport: self,
            cancellation,
        }))
    }
    fn activate(&self) -> Result<(), BackendError> {
        for auxiliary in &self.auxiliaries {
            if let Err(error) = auxiliary.activate() {
                self.cancel();
                return Err(error);
            }
        }
        if let Err(error) = self.state.activate() {
            // Cancellation can win after auxiliary admission but before the
            // native start gate. Roll back every admitted resource immediately.
            self.cancel();
            return Err(error);
        }
        Ok(())
    }
    fn cancel(&self) {
        self.state.cancel();
        for auxiliary in &self.auxiliaries {
            if catch_unwind(AssertUnwindSafe(|| auxiliary.cancel())).is_err() {
                self.state.fail(BackendError::WorkerPanicked);
            }
        }
        self.observations.clear(self.generation);
    }
    fn failure(&self) -> Option<BackendError> {
        self.state
            .failure
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .map(|failure| failure.error.clone())
    }
    fn status(&self) -> OwnerStatus {
        // The failure is read twice on purpose: `cancel` may itself panic in
        // an auxiliary's cancel hook, and that panic is recorded as the
        // worker failure; the status must report it over the native error
        // that triggered the cancel (rt-check: native_failure_and_
        // auxiliary_cancel_panic_do_not_deadlock_status).
        if self.failure().is_some() {
            self.cancel();
            return OwnerStatus::Failed(self.failure().expect("failure retained until join"));
        }
        let mut starting = false;
        for auxiliary in &self.auxiliaries {
            match auxiliary.status() {
                OwnerStatus::Failed(error) => {
                    self.state.fail(error);
                    self.cancel();
                    return OwnerStatus::Failed(
                        self.failure().expect("auxiliary failure retained"),
                    );
                }
                OwnerStatus::Starting => starting = true,
                OwnerStatus::Running => {}
            }
        }
        if !starting
            && self
                .workers
                .iter()
                .all(|w| w.started.load(Ordering::Acquire))
            && !self.state.stop.load(Ordering::Acquire)
        {
            self.observations.running(self.generation);
            OwnerStatus::Running
        } else {
            OwnerStatus::Starting
        }
    }
    fn take_error(
        &self,
        cancellation: &CancellationToken,
        suppress_recovered: bool,
    ) -> Option<BackendError> {
        let failure = self
            .state
            .failure
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        // Only the complete stop/release/drop/auxiliary aggregate can spend a
        // recovery ticket. A user cancellation fences authorization.
        failure.and_then(|failure| {
            let authorized = !cancellation.is_cancelled()
                && failure.recovery.is_some_and(|ticket| ticket.request());
            (!(authorized && suppress_recovered)).then_some(failure.error)
        })
    }
    fn cleanup(&mut self) {
        log::debug!(
            target: "moiren::audio::professional",
            "transport cleanup started: generation={} workers={} auxiliaries={}",
            self.generation,
            self.workers.len(),
            self.auxiliaries.len(),
        );
        self.state.cancel();
        for auxiliary in &self.auxiliaries {
            if catch_unwind(AssertUnwindSafe(|| auxiliary.cancel())).is_err() {
                self.state.fail(BackendError::WorkerPanicked);
            }
        }
        // Each worker gets its own full deadline — clipped by the one
        // transport-level budget shared by the whole cleanup pass below:
        // healthy teardowns run in milliseconds regardless of the budget,
        // while a wedged driver release is fenced and abandoned at its
        // deadline instead of parking Stop, re-apply, and app exit
        // (issue #105 teardown bound).
        let worker_deadline = teardown_deadline();
        let total_deadline = Instant::now() + teardown_budget();
        for worker in &mut self.workers {
            let deadline = (Instant::now() + worker_deadline).min(total_deadline);
            if let Err(error) = worker.join_within(deadline) {
                self.state.fail(error);
            }
        }
        #[cfg(windows)]
        if let Some(standby) = &mut self.standby {
            let deadline = (Instant::now() + worker_deadline).min(total_deadline);
            if let Err(error) = standby.join_within(deadline) {
                self.state.fail(error);
            }
        }
        for mut auxiliary in self.auxiliaries.drain(..) {
            // The same transport-level budget covers auxiliary joins, so a
            // stack of wedged auxiliaries cannot outlive the cap either.
            let deadline = (Instant::now() + teardown_deadline()).min(total_deadline);
            if let Err(error) = catch_unwind(AssertUnwindSafe(|| auxiliary.join(deadline)))
                .unwrap_or(Err(BackendError::WorkerPanicked))
            {
                self.state.fail(error);
            }
            // Auxiliaries may own native leases too. Their destruction must be
            // included in authorization, not deferred to Transport::drop.
            if catch_unwind(AssertUnwindSafe(|| drop(auxiliary))).is_err() {
                self.state.fail(BackendError::WorkerPanicked);
            }
        }
        self.observations.clear(self.generation);
        log::debug!(
            target: "moiren::audio::professional",
            "transport cleanup finished: generation={}",
            self.generation,
        );
    }
}
impl<S: ProcessingSample> Drop for Transport<S> {
    fn drop(&mut self) {
        self.cleanup();
    }
}
impl<S: ProcessingSample> PreparedTransport<S> for Transport<S> {
    fn attach(
        mut self: Box<Self>,
        mut engine: Engine<S>,
        bindings: &CompiledBindings,
        cancel: CancellationToken,
    ) -> Result<Box<dyn BackendOwner<S>>, Box<AttachFailure<S>>> {
        let validate = || -> Result<(), BackendError> {
            if cancel.is_cancelled() {
                return Err(BackendError::Cancelled);
            }
            for node in &self.sinks {
                if bindings.node(*node).is_none() {
                    return Err(unsupported(
                        UnsupportedKind::InvalidRequest,
                        "compiled transport sink is missing",
                    ));
                }
            }
            Ok(())
        };
        if let Err(error) = validate() {
            return Err(Box::new(AttachFailure { engine, error }));
        }
        if engine.plan_switching_enabled() {
            for node in &self.sinks {
                if let Err(error) = engine.require_sink_reuse(bindings.node(*node).unwrap()) {
                    return Err(Box::new(AttachFailure {
                        engine,
                        error: unsupported(UnsupportedKind::InvalidRequest, error),
                    }));
                }
            }
        }
        let state = self.state.clone();
        if let Err(error) = cancel.on_cancel(move || state.cancel()) {
            return Err(Box::new(AttachFailure { engine, error }));
        }
        self.timeline.publish(&engine);
        self.slot.put(engine);
        self.observations
            .publish(self.generation, std::mem::take(&mut self.streams));
        Ok(Box::new(Owner {
            transport: self,
            cancellation: cancel,
        }))
    }
}

struct Owner<S: ProcessingSample> {
    transport: Box<Transport<S>>,
    cancellation: CancellationToken,
}
struct FollowerOwner<S: ProcessingSample> {
    transport: Box<Transport<S>>,
    cancellation: CancellationToken,
}
impl<S: ProcessingSample> VirtualResourceSession for FollowerOwner<S> {
    fn activate(&self) -> Result<(), BackendError> {
        if self.cancellation.is_cancelled() {
            return Err(BackendError::Cancelled);
        }
        self.transport
            .observations
            .publish(self.transport.generation, self.transport.streams.clone());
        self.transport.activate()
    }
    fn cancel(&self) {
        self.transport.cancel();
    }
    fn status(&self) -> OwnerStatus {
        self.transport.status()
    }
    fn stop_and_join(mut self: Box<Self>) -> Result<(), BackendError> {
        self.transport.cleanup();
        // The virtual owner must receive the actual capture error even if a
        // native recovery event was authorized after successful retirement.
        self.transport
            .take_error(&self.cancellation, false)
            .map_or(Ok(()), Err)
    }
}
impl<S: ProcessingSample> BackendOwner<S> for Owner<S> {
    fn activate(&self) -> Result<(), BackendError> {
        if self.cancellation.is_cancelled() {
            return Err(BackendError::Cancelled);
        }
        self.transport.activate()
    }
    fn cancel(&self) {
        self.transport.cancel();
    }
    fn status(&self) -> OwnerStatus {
        self.transport.status()
    }
    fn timeline(&self) -> Option<OwnerTimeline> {
        self.transport.timeline.snapshot()
    }
    fn stop_and_join(mut self: Box<Self>) -> OwnerReturn<S> {
        self.transport.cleanup();
        // `None` only when a wedged master never made it past the run loop
        // (the runtime handoff precedes stop/release precisely so a wedged
        // teardown still returns it): the abandoned worker still holds the
        // Engine and drops it when the driver call finally completes.
        let engine = self.transport.slot.take();
        let error = self.transport.take_error(&self.cancellation, true);
        OwnerReturn { engine, error }
    }
}
