//! Application intent and bounded workers; the service owns the active control
//! endpoint and native session driver, while the UI receives owned snapshots.

#[forbid(unsafe_code)]
mod backend;
#[forbid(unsafe_code)]
mod context;
#[forbid(unsafe_code)]
mod core;
#[forbid(unsafe_code)]
mod exports;
#[forbid(unsafe_code)]
mod fault_causes;
#[forbid(unsafe_code)]
mod graph;
#[forbid(unsafe_code)]
mod jobs;
#[cfg(test)]
#[forbid(unsafe_code)]
mod jobs_tests;
#[forbid(unsafe_code)]
mod mailbox;
#[forbid(unsafe_code)]
mod managed;
#[forbid(unsafe_code)]
mod media;
#[forbid(unsafe_code)]
mod model;
#[cfg(test)]
#[forbid(unsafe_code)]
mod persist_tests;
#[forbid(unsafe_code)]
mod plugin_cache;
#[forbid(unsafe_code)]
mod plugins;
#[cfg(any(windows, test))]
mod process_probe;
#[forbid(unsafe_code)]
mod publish;
mod recording;
#[forbid(unsafe_code)]
mod runtime;
#[cfg(test)]
#[forbid(unsafe_code)]
mod settings_tests;
#[forbid(unsafe_code)]
mod signals;
#[forbid(unsafe_code)]
mod startup;
#[cfg(any(test, feature = "test-support"))]
#[path = "managed/test_backend.rs"]
#[forbid(unsafe_code)]
pub mod test_backend;
#[cfg(feature = "test-support")]
pub use managed::rig::Rig;
#[cfg(windows)]
#[forbid(unsafe_code)]
mod vad_sessions;
#[cfg(windows)]
#[forbid(unsafe_code)]
mod windows;
pub use crate::plugin_host::PluginLiveStatus;
pub use backend::*;
pub use context::{DeferredPermit, MAX_PENDING_JOBS, ServiceContext};
pub use exports::*;
use graph::primary_node_of;
pub use graph::{
    BuiltinParameter, BuiltinState, BuiltinValue, CompressorParameter, CompressorState,
    DynamicsProcessor, EqBandEdit, GraphEdit, GraphFault, GraphNodeState, GraphPreparation,
    GraphSnapshot, GraphSubject, MixerModeLabel, MixerState, NODE_TINT_COUNT, ServiceGraph,
    SidechainParameter, SidechainValueError, channel_weights, clock_master, default_label,
    validate_node_state,
};
// Saved latency intent lives with the shared value types.
use managed::LevelRegistry;
pub use managed::{LevelLease, LevelSource, ManagedDriver};
pub use media::*;
pub use moiren_app_model::AudioLatencyProfile;
pub use moiren_engine::audio_config::*;
#[cfg(feature = "test-support")]
pub use plugins::test_support;
pub use plugins::{
    PluginAssignment, PluginAvailability, PluginEntry, PluginLibrary, PluginProbeFailure,
    PluginProbeFailureKind, PluginQuarantine, PluginScanScope, PluginUnsupported, empty_library,
    run_forced_plugin_scan, run_sandbox_scan,
};
pub use publish::snapshot;
use publish::{small_snapshot_inputs_match, snapshot_revision};
pub use recording::{
    DateTimeParts, RecordingCard, RecordingFormat, RecordingPhase, RecordingPreview,
    RecordingService, RecordingSnapshot,
};
#[cfg(feature = "test-support")]
pub use runtime::CoreDriver;
pub use runtime::{RoundBudget, ServiceDriver, ServiceJoinError, ServiceRuntime};
pub use runtime::{service_round_us, service_wakes};
pub use signals::{SignalTopics, SpectrumTopic, SubscriptionDeliveryError, SubscriptionTicket};
pub use startup::context_from_startup_documents;
#[cfg(any(windows, test))]
pub(crate) use startup::load_desktop_preferences;
#[cfg(windows)]
pub use windows::WindowsBackend;

#[derive(Debug, thiserror::Error)]
pub enum ServiceStartError {
    #[error(transparent)]
    Persistence(#[from] moiren_project::PersistenceError),
    #[error("invalid startup intent: {0}")]
    InvalidStartup(String),
    #[error("service or worker spawn failed: {0}")]
    WorkerSpawn(std::io::Error),
    #[error("native application service is only supported on Windows")]
    UnsupportedPlatform,
}
pub fn start_service() -> Result<ServiceRuntime, ServiceStartError> {
    start_desktop_service().map(|(runtime, _)| runtime)
}

pub fn start_desktop_service()
-> Result<(ServiceRuntime, moiren_project::DesktopPreferences), ServiceStartError> {
    #[cfg(windows)]
    {
        let (context, startup) = load_desktop_preferences(moiren_project::preferences_path());
        let runtime = spawn_desktop_runtime(
            ManagedDriver::windows(),
            context,
            startup.recovery.as_deref(),
        )
        .map_err(ServiceStartError::WorkerSpawn)?;
        Ok((runtime, startup))
    }
    #[cfg(not(windows))]
    {
        Err(ServiceStartError::UnsupportedPlatform)
    }
}

#[cfg(any(windows, test))]
use std::io;

#[cfg(any(windows, test))]
fn spawn_desktop_runtime(
    driver: ManagedDriver,
    mut context: ServiceContext,
    recovery: Option<&str>,
) -> io::Result<ServiceRuntime> {
    let mut driver = if let Some(problem) = recovery {
        log::warn!(target: "moiren::app", "startup recovery: {problem}");
        // Keep the workspace usable without admitting any audio owner
        // until the user has seen the failure and starts explicitly.
        driver
    } else if context.loaded_project.is_some() {
        driver.with_automatic_resume()
    } else {
        driver.with_automatic_startup()
    };
    driver.queue_startup_plugin_scan(&mut context);
    ServiceRuntime::spawn_with_context(driver, context)
}

pub use core::*;
pub use jobs::*;
pub use mailbox::*;
pub use model::*;

// Retained from the pre-split module root: `service` submodules consume these
// through `use super::*`, so the loop's std vocabulary stays importable from
// the service namespace.
use std::{
    collections::VecDeque,
    sync::{Arc, atomic::Ordering},
    thread,
    time::Duration,
};
// Test-only service modules reach this through `use super::*`.
#[cfg(test)]
use std::sync::mpsc;
