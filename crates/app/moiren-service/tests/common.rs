//! The service library under test builds without test-support by default.
pub use super::harness::{finish_service as finish, spawn_service as service, wait_for};
use moiren_service::service::{AppHandle, AppSnapshot};
use std::{sync::Arc, time::Duration};

/// Blocks for the service's first published snapshot (2s budget, matching
/// the UI-side `initial_snapshot`).
pub fn wait_snapshot(handle: &AppHandle) -> Arc<AppSnapshot> {
    wait_for(Duration::from_secs(2), || handle.try_snapshot())
}
