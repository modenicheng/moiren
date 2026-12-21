//! Shared harness primitives for the engine backend test targets.
//!
//! Mounted both by `engine_backend/tests.rs`'s fake devices and by the
//! rt-check-shadowed `recovery_host_tests.rs`, so both harnesses use one
//! release latch and one set of deterministic backend error constructors.
#![allow(dead_code)]

use moiren_engine::host::{AbsentKind, BackendError, UnavailableKind};
use std::{
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

const GATE_RELEASE_TIMEOUT: Duration = Duration::from_secs(5);
const GATE_ENTER_TIMEOUT: Duration = Duration::from_secs(5);
const GATE_POLL_INTERVAL: Duration = Duration::from_millis(2);

/// One-shot release latch: fake factories block on [`Gate::wait`] (or pause
/// on [`Gate::pause`]) like a wedged driver call until the test opens the
/// gate. The entry count lets tests prove the wedged call was actually
/// entered before they cancel — otherwise a worker can observe the stop
/// before it ever blocks, and the teardown under test never happens.
#[derive(Clone, Default)]
pub(super) struct Gate {
    latch: Arc<(Mutex<bool>, Condvar)>,
    entered: Arc<AtomicUsize>,
}

impl Gate {
    pub(super) fn wait(&self) {
        self.entered.fetch_add(1, Ordering::AcqRel);
        let (lock, cvar) = &*self.latch;
        let mut opened = lock.lock().unwrap();
        while !*opened {
            opened = cvar.wait(opened).unwrap();
        }
    }

    pub(super) fn open(&self) {
        let (lock, cvar) = &*self.latch;
        *lock.lock().unwrap() = true;
        cvar.notify_all();
    }

    pub(super) fn pause(&self) {
        self.entered.fetch_add(1, Ordering::AcqRel);
        let (lock, cvar) = &*self.latch;
        let opened = lock.lock().unwrap();
        let (opened, timeout) = cvar
            .wait_timeout_while(opened, GATE_RELEASE_TIMEOUT, |opened| !*opened)
            .unwrap();
        assert!(
            *opened && !timeout.timed_out(),
            "test gate was not released"
        );
    }

    pub(super) fn release(&self) {
        self.open();
    }

    /// How many callers are inside (or have passed through) `wait`/`pause`;
    /// blocks until at least one caller has entered.
    pub(super) fn entered(&self) -> usize {
        let deadline = Instant::now() + GATE_ENTER_TIMEOUT;
        loop {
            let entered = self.entered.load(Ordering::Acquire);
            if entered != 0 {
                return entered;
            }
            assert!(Instant::now() < deadline, "fixture did not reach barrier");
            std::thread::park_timeout(GATE_POLL_INTERVAL);
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Faults {
    pub open: bool,
    pub start: bool,
    pub wait: bool,
    pub stop: bool,
    pub release: bool,
    pub drop: bool,
    pub recover: bool,
    pub wrong_rate: bool,
    pub wrong_format: bool,
    pub wrong_period: bool,
    /// `stop()` blocks on the teardown gate — a wedged driver release.
    pub hang_stop: bool,
    /// `wait()` blocks on the teardown gate from the first call — a worker
    /// wedged mid-run.
    pub hang_wait: bool,
}

pub(super) fn native_error(phase: &str) -> BackendError {
    BackendError::Failed(format!("injected native {phase} failure"))
}

/// The runtime-unplug absence class a real WASAPI stream reports from its
/// endpoint-invalidation latch.
pub(super) fn absence_error() -> BackendError {
    BackendError::ResourceAbsent {
        kind: AbsentKind::RemovedOrInactive,
        detail: "selected WASAPI endpoint was removed or became inactive".into(),
    }
}

pub(super) fn session_error() -> BackendError {
    BackendError::ResourceUnavailable {
        kind: UnavailableKind::PlatformFailure,
        detail: "injected VAD session failure".into(),
    }
}

pub(super) fn wait_until(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !condition() {
        assert!(Instant::now() < deadline, "fake owner watchdog");
        std::thread::yield_now();
    }
}
