//! Portable audio clock adaptation for native audio owners: bounded capture
//! clock bridges, follower servos, windowed-sinc SRC, latency telemetry and
//! capture statistics. The platform transports consume these types; nothing
//! here touches Win32 except the cfg-isolated QPC read in `latency::clock`.
//!
//! Every module is prepared once on a control thread and then runs on an RT
//! callback thread without allocation, locking or blocking; the integration
//! tests pin those allocation-free contracts.
//!
// Every module whose subtree contains no `unsafe` carries
// `#[forbid(unsafe_code)]`; `latency::clock` holds the crate's only unsafe
// calls (the Windows-only QPC reads).
#[forbid(unsafe_code)]
pub mod clock;
#[forbid(unsafe_code)]
pub mod clock_bridge;
#[forbid(unsafe_code)]
mod duration;
pub mod latency;
#[forbid(unsafe_code)]
pub mod resample;
#[forbid(unsafe_code)]
pub mod servo;
#[forbid(unsafe_code)]
pub mod stats;

pub use duration::{DurationError, SessionDuration};

/// Native WASAPI/virtual-endpoint sample rate every owner targets. The engine
/// may still run at another rate; owners adapt through the clock bridge and
/// boundary resamplers.
pub const NATIVE_SAMPLE_RATE: u32 = 48_000;

/// The stereo f64 carrier is independent of the Engine's processing precision.
pub type StereoFrame = [f64; 2];
