//! Only kernel handles, prepared ring endpoints and scalars cross owner threads.
use super::{CaptureError, CaptureReport};
use crate::StopSignal;
use crate::clock_bridge::{BridgeObserver, ClockSource};
use crate::win32_raii::{WaitOutcome, wait_for_handles};
use std::{
    os::windows::io::{AsRawHandle, OwnedHandle as StdHandle},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
};
use windows::Win32::{Foundation::HANDLE, System::Threading::SetEvent};

pub(crate) mod packet;
pub(crate) mod preparation;
pub(crate) mod stream;

pub(crate) fn api<T>(
    stage: &'static str,
    result: windows::core::Result<T>,
) -> Result<T, CaptureError> {
    crate::negotiation::stage(stage, result).map_err(CaptureError::from)
}

impl From<crate::negotiation::StageError> for CaptureError {
    fn from(failure: crate::negotiation::StageError) -> Self {
        CaptureError::Api {
            stage: failure.stage,
            hresult: failure.hresult,
        }
    }
}

pub(crate) fn handle(value: &StdHandle) -> HANDLE {
    HANDLE(value.as_raw_handle())
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wake {
    Stop,
    TargetExited,
    Audio,
    Timeout,
}
pub(crate) fn wait_target(
    stop: HANDLE,
    audio: HANDLE,
    target: Option<HANDLE>,
    timeout_ms: u32,
) -> Result<Wake, CaptureError> {
    // Lowest signaled index wins. Stop must also work without any audio wake.
    let handles = [stop, target.unwrap_or(audio), audio];
    let handles = if target.is_some() {
        &handles[..]
    } else {
        &handles[..2]
    };
    match wait_for_handles(handles, timeout_ms).map_err(|error| CaptureError::Api {
        stage: "WaitForMultipleObjects(capture)",
        hresult: error.code().0,
    })? {
        WaitOutcome::Signaled(0) => Ok(Wake::Stop),
        WaitOutcome::Signaled(1) if target.is_some() => Ok(Wake::TargetExited),
        WaitOutcome::Signaled(_) => Ok(Wake::Audio),
        WaitOutcome::Timeout => Ok(Wake::Timeout),
    }
}

pub struct CaptureSession {
    started: Arc<AtomicBool>,
    unavailable: Arc<AtomicBool>,
    outcome: Arc<std::sync::OnceLock<CaptureOutcome>>,
    stop: Arc<StdHandle>,
    worker: Option<JoinHandle<CaptureReport>>,
}
pub(crate) type CaptureOutcome = Result<super::CaptureStatus, CaptureError>;
impl CaptureSession {
    /// True only after the native client successfully starts.
    pub fn has_started(&self) -> bool {
        self.started.load(Ordering::Acquire)
    }
    pub(crate) fn unavailable_flag(&self) -> Arc<AtomicBool> {
        self.unavailable.clone()
    }
    pub(crate) fn outcome(&self) -> Option<CaptureOutcome> {
        self.outcome.get().copied()
    }
    pub(crate) fn outcome_handle(&self) -> Arc<std::sync::OnceLock<CaptureOutcome>> {
        self.outcome.clone()
    }

    /// Link a render owner to this stream before starting output. Both observe
    /// cancellation immediately, independently of final COM cleanup/join.
    pub fn stop_signal(&self) -> StopSignal {
        StopSignal {
            event: Arc::clone(&self.stop),
        }
    }
    pub fn request_stop(&self) -> Result<(), CaptureError> {
        api("SetEvent(capture stop)", unsafe {
            SetEvent(handle(&self.stop))
        })
    }
    pub fn is_finished(&self) -> bool {
        self.worker.as_ref().is_none_or(JoinHandle::is_finished)
    }
    /// The report is returned after Stop and owner-thread COM destruction.
    pub fn join(mut self) -> Result<CaptureReport, CaptureError> {
        self.worker
            .take()
            .expect("owned capture worker")
            .join()
            .map_err(|_| CaptureError::WorkerPanicked)
    }
    /// Bounded variant of [`CaptureSession::join`] (issue #105 teardown
    /// bound): a worker wedged in its COM wind-down past `deadline` is
    /// detached — its apartment unwinds on that thread when the call
    /// finally returns — and the loss of the report is reported as an
    /// error instead of parking the retirement lane forever.
    pub fn join_within(
        mut self,
        deadline: std::time::Instant,
    ) -> Result<CaptureReport, CaptureError> {
        let worker = self.worker.take().expect("owned capture worker");
        join_bounded(worker, deadline)
    }
}
/// Wait for the worker until `deadline`, then detach it: a wedged
/// `Initialize`/`Stop`/COM wind-down must not park the waiting thread
/// forever (issue #105 teardown bound). The abandoned worker's apartment
/// unwinds on its own thread whenever the driver call finally returns.
fn join_bounded(
    worker: JoinHandle<CaptureReport>,
    deadline: std::time::Instant,
) -> Result<CaptureReport, CaptureError> {
    while !worker.is_finished() {
        if std::time::Instant::now() >= deadline {
            drop(worker);
            return Err(CaptureError::TeardownTimeout);
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    worker.join().map_err(|_| CaptureError::WorkerPanicked)
}
impl Drop for CaptureSession {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            let _ = self.request_stop();
            // The fallback join is bounded like every other teardown join
            // (issue #105): this drop covers the handshake-failure paths
            // where no explicit `join`/`join_within` caller owns the
            // worker, so a wedged COM wind-down detaches here instead of
            // parking the dropping control thread forever. The lost report
            // is unrecoverable on this path by construction; the timeout
            // is deliberately swallowed.
            let _ = join_bounded(
                worker,
                std::time::Instant::now() + crate::NATIVE_TEARDOWN_DEADLINE,
            );
        }
    }
}
pub struct PreparedCapture {
    pub session: CaptureSession,
    pub source: ClockSource,
    pub observer: BridgeObserver,
    pub sample_rate: u32,
    pub channels: usize,
    /// Capacity returned by the native client, when available.
    pub buffer_frames: Option<u32>,
}
pub(crate) struct Startup {
    pub(crate) source: ClockSource,
    pub(crate) observer: BridgeObserver,
    pub(crate) sample_rate: u32,
    pub(crate) channels: usize,
    pub(crate) buffer_frames: Option<u32>,
}
/// Deadline for the startup handshake (issue #105 open bound): the worker
/// holds the negotiation, process-loopback activation (itself bounded at
/// 10 s), `Initialize` and `SetEventHandle`, so this wait is the control
/// thread's only unbounded exposure during capture preparation. A wedged
/// native call must degrade preparation into an error instead of freezing
/// `moiren-host-prepare` forever. Deliberately equal to the professional
/// backend's per-group `OPEN_DEADLINE`.
const STARTUP_HANDSHAKE_DEADLINE: std::time::Duration = std::time::Duration::from_secs(10);

/// Non-RT startup handshake. Native negotiation happens on the worker, so a
/// rejected format can never be attached to a supposedly running graph.
pub(crate) fn start_owner(
    signal: StopSignal,
    owner: impl FnOnce(
        Arc<StdHandle>,
        mpsc::SyncSender<Result<Startup, CaptureError>>,
        Arc<AtomicBool>,
    ) -> (CaptureReport, CaptureOutcome)
    + Send
    + 'static,
) -> Result<PreparedCapture, CaptureError> {
    let stop = signal.event;
    let worker_stop = Arc::clone(&stop);
    let started = Arc::new(AtomicBool::new(false));
    let worker_started = started.clone();
    let unavailable = Arc::new(AtomicBool::new(false));
    let worker_unavailable = unavailable.clone();
    let outcome = Arc::new(std::sync::OnceLock::new());
    let worker_outcome = outcome.clone();
    let (tx, rx) = mpsc::sync_channel(1);
    let thread_guard = moiren_engine::threads::register_thread(
        "moiren-shared-capture",
        moiren_engine::threads::ThreadClass::Rt,
    );
    let worker = thread::Builder::new()
        .name("moiren-shared-capture".into())
        .spawn(move || {
            thread_guard.enter();
            let (report, result) = owner(worker_stop, tx, worker_started);
            if result == Ok(super::CaptureStatus::TargetExited)
                || result.is_err_and(crate::process_loopback::capture_is_unavailable)
            {
                worker_unavailable.store(true, Ordering::Release);
                if let Err(error) = result {
                    log::warn!(target: "moiren::audio::process_capture", "process capture unavailable for {:?}: {error}", report.process);
                }
            }
            let _ = worker_outcome.set(result);
            report
        })
        .map_err(|error| CaptureError::WorkerSpawn {
            code: error.raw_os_error(),
        })?;
    let session = CaptureSession {
        stop,
        started,
        unavailable,
        outcome,
        worker: Some(worker),
    };
    match rx.recv_timeout(STARTUP_HANDSHAKE_DEADLINE) {
        Ok(Ok(ready)) => Ok(PreparedCapture {
            session,
            source: ready.source,
            observer: ready.observer,
            sample_rate: ready.sample_rate,
            channels: ready.channels,
            buffer_frames: ready.buffer_frames,
        }),
        Ok(Err(error)) => {
            drop(session);
            Err(error)
        }
        Err(mpsc::RecvTimeoutError::Timeout) => {
            // The worker is wedged inside its native wind-up (issue #105
            // open bound): signal the stop event and drop the session —
            // its bounded Drop join detaches the worker, so a wedged COM
            // call unwinds on the worker thread whenever it finally
            // returns, instead of freezing `moiren-host-prepare`.
            let _ = session.request_stop();
            drop(session);
            Err(CaptureError::HandshakeTimeout)
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            // A panic before the handshake must be distinguished from an API
            // failure, and joining must not detach a partially opened stream.
            // The panicked worker is already unwinding, so the join clears
            // the deadline quickly; the bound only guards a wedged tail.
            let _ = session.request_stop();
            session.join_within(std::time::Instant::now() + STARTUP_HANDSHAKE_DEADLINE)?;
            Err(CaptureError::StartupLost)
        }
    }
}
