//! Prepared virtual boundaries and the single Engine's virtual realtime clock.
//!
//! Transport factories run on control, transport workers own driver operations,
//! and graph callbacks see only bounded preallocated audio bridges. A virtual
//! clock drives the project while no physical render master is available.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectClock {
    Physical(moiren_core::graph::NodeId),
    VirtualRealtime,
}

mod boundary;
mod clock;
mod provider;

/// USB/IP transport counters surfaced in the device timing panel: where a
/// [`BoundaryProbeSample::transport`] snapshot comes from.
#[cfg(windows)]
pub use boundary::TransportStats;
pub use boundary::{
    BoundaryProbe, BoundaryProbeSample, VirtualMicrophoneSink, VirtualPlaybackSource,
};
#[allow(unused_imports)]
pub use clock::{ClockError, ClockSchedule, ClockTick};
#[allow(unused_imports)]
pub use provider::{
    PreparedVirtualMicrophone, PreparedVirtualPlayback, VirtualBoundaryProvider,
    VirtualBoundaryRequest, VirtualResourceSession, VirtualSessions, bind_microphone_sink,
    bind_playback_source,
};

#[cfg(windows)]
mod owner;
#[cfg(windows)]
mod pacer;
#[cfg(windows)]
pub use owner::VirtualPreparedTransport;
#[cfg(windows)]
pub use pacer::{ClockWake, QpcClockFactory, VirtualClockFactory, VirtualRealtimeClock};
