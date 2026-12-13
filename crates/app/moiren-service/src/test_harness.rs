//! Service fixtures shared by unit tests, integration tests and the desktop harness.
use super::ServiceRuntime;
use std::time::{Duration, Instant};

/// Sleep between polls; the deadline, not the interval, is the budget.
const POLL_INTERVAL: Duration = Duration::from_millis(1);

/// Spawns the headless core-driver service used by UI-level tests.
pub fn spawn_service() -> ServiceRuntime {
    ServiceRuntime::spawn().unwrap()
}

/// Requests exit and joins the service thread; the only UI-side join.
pub fn finish_service(runtime: ServiceRuntime) {
    runtime.handle().request_exit();
    runtime.join().unwrap();
}

/// Polls until `poll` returns true, panicking once `timeout` elapses.
#[track_caller]
pub fn wait_until(timeout: Duration, mut poll: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while !poll() {
        assert!(
            Instant::now() < deadline,
            "condition unmet within {timeout:?} (called at {:?})",
            std::panic::Location::caller()
        );
        std::thread::sleep(POLL_INTERVAL);
    }
}

/// Polls until `poll` yields a value, panicking once `timeout` elapses.
#[track_caller]
pub fn wait_for<T>(timeout: Duration, mut poll: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(value) = poll() {
            return value;
        }
        assert!(
            Instant::now() < deadline,
            "value unmet within {timeout:?} (called at {:?})",
            std::panic::Location::caller()
        );
        std::thread::sleep(POLL_INTERVAL);
    }
}
