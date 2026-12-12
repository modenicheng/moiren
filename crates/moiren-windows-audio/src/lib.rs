//! Windows audio backends: ASIO and WASAPI Shared capture/render, process
//! loopback, VAD virtual devices, and the engine_backend seam adapting them
//! to the engine transport (plus the probe tooling they share).
//!
//! The canonical thread/realtime-boundary map for this crate — every thread
//! that drives audio, what each may do, and which module owns it — lives in
//! `docs/platform/windows-audio-threads.md`. Two test files are deliberately
//! absent from every crate target and compile only under `tools/rt-check`
//! (`#[path]` shadow mounts): `asio_rt_tests.rs` and
//! `engine_backend/recovery_host_tests.rs`.

#[cfg(all(windows, target_pointer_width = "64"))]
pub mod asio;
#[cfg(windows)]
pub(crate) mod bridge;
pub mod buffer_support;
pub mod capture;
#[cfg(any(windows, test))]
pub(crate) mod capture_packet;
// Sample codecs serve the Windows capture paths and the round-trip unit
// tests; the portable consumer (resample) moved to moiren-audio-clock, so a
// Linux library build has no remaining user for the module.
#[cfg(any(windows, test))]
pub(crate) mod codec;
// The portable clock/SRC/servo machinery lives in moiren-audio-clock. The
// module re-exports keep every `crate::` path inside this crate and the
// public surface for engine/app/rt-check stable; `resample`/`servo` were
// pub(crate) here and stay crate-private through the capped re-export.
pub(crate) use moiren_audio_clock::NATIVE_SAMPLE_RATE;
pub use moiren_audio_clock::clock_bridge;
pub use moiren_audio_clock::latency;
pub use moiren_audio_clock::stats;
pub use moiren_audio_clock::{DurationError, SessionDuration};
pub(crate) use moiren_audio_clock::{resample, servo};
// Offline clock-fit analysis consumed only by the probe-tools `physical`
// module; keeping it gated avoids exporting a probe-only analysis surface
// from library builds.
#[cfg(all(windows, feature = "probe-tools"))]
pub use moiren_audio_clock::clock;
#[cfg(windows)]
pub mod engine_backend;
pub(crate) mod format;
pub mod native;
pub mod process_loopback;
pub mod session_mixer;
#[cfg(windows)]
pub mod usbip_playback;
pub mod vad;
#[cfg(windows)]
pub mod wasapi;

pub mod virtual_owner;

/// Per-resource teardown deadline for native owners (issue #105): healthy
/// stop/release/drop runs in tens of milliseconds per device (ASIO resets
/// the slowest healthy case on record, well under a second), so 2 s bounds
/// one wedged driver wind-down at a still-responsive Stop without falsely
/// abandoning a slow-but-alive teardown — and stays tighter than the 10 s
/// open bound because teardown blocks a user-initiated Stop or app exit.
///
/// This bounds **one** resource (worker, auxiliary, capture session, ASIO
/// detach barrier). The professional transport additionally caps its whole
/// serial cleanup pass at a multiple of this deadline
/// (`engine_backend/owner.rs::teardown_budget`), so many simultaneously
/// wedged drivers stretch Stop and exit to that budget, not to
/// groups × this deadline.
///
/// Windows-only like both of its users (the professional and virtual
/// owners); other platforms compile no native owner teardown.
#[cfg(windows)]
pub(crate) const NATIVE_TEARDOWN_DEADLINE: std::time::Duration = std::time::Duration::from_secs(2);

#[cfg(windows)]
mod session;
#[cfg(windows)]
pub use session::{Activation, ActivationGate, GateError, StopSignal};

// Example-only probe tooling. These modules drive real WASAPI/SWDevice COM
// surfaces exclusively for the `w00_*`/`exclusive_probe` examples; they are
// kept out of library builds (and out of consumer dependency graphs) behind
// the opt-in `probe-tools` feature. Enable it to build the probe examples.
#[cfg(all(windows, feature = "probe-tools"))]
pub mod probe;

#[cfg(all(windows, feature = "probe-tools"))]
pub mod exclusive_probe;

#[cfg(all(windows, feature = "probe-tools"))]
pub mod physical;

#[cfg(all(windows, feature = "probe-tools"))]
pub mod swdevice;

#[cfg(windows)]
mod catalog;
#[cfg(windows)]
pub use catalog::{
    CatalogListing, CatalogNotifications, CatalogSnapshot, DefaultEndpoint, EndpointSnapshot,
    owned_snapshot as catalog_snapshot,
};
#[cfg(windows)]
mod win32_raii;

#[cfg(windows)]
pub(crate) mod negotiation;
