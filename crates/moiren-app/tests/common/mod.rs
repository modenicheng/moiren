//! Desktop integration tests use the same service harness as UI unit tests.
use moiren_app::service::{AppHandle, AppSnapshot};
use moiren_service::test_harness::wait_for;
pub use moiren_service::test_harness::{finish_service as finish, spawn_service as service};
// Only the headless UI suite (`ui_acceptance`) polls with `wait_until`; gate
// the re-export with it so default-feature `--all-targets` builds stay clean.
#[cfg(feature = "gpui-test")]
pub use moiren_service::test_harness::wait_until;
use std::{sync::Arc, time::Duration};

/// Blocks for the service's first published snapshot (2s budget, matching
/// the UI-side `initial_snapshot`).
pub fn wait_snapshot(handle: &AppHandle) -> Arc<AppSnapshot> {
    wait_for(Duration::from_secs(2), || handle.try_snapshot())
}
