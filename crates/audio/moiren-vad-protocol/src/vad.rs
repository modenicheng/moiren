//! Control-side ABI v2 lifecycle and bounded PCM IO for the Moiren VAD driver.
//!
//! A raw PDO is not a WASAPI audio endpoint. This module does not provide an
//! engine backend, installation, or default-device policy. Discovery, lifecycle,
//! PCM IO, polling and cancellation drains belong on control/IO owner threads.
//! The PCM helper never performs IO on Engine render.
//!
// Every module whose subtree contains no `unsafe` carries
// `#[forbid(unsafe_code)]`; the cfg(windows) control/IO owner modules
// (`control_io`, `discovery`, `pcm`) and `pcm_bridge`'s diagnostic QPC read
// hold this crate's only unsafe blocks. `pcm_slots` is pub for the owner
// crate's host-side slot tests, which share the fixed-slot rules.
#[cfg(windows)]
#[forbid(unsafe_code)]
mod client;
#[cfg(windows)]
mod control_io;
#[cfg(windows)]
mod discovery;
#[forbid(unsafe_code)]
mod format;
#[cfg(any(windows, test))]
#[forbid(unsafe_code)]
mod interface_path;
#[cfg(windows)]
mod pcm;
mod pcm_bridge;
pub mod pcm_slots;
#[forbid(unsafe_code)]
mod protocol;

#[cfg(windows)]
pub use client::{ClientError, ControlClient};
#[cfg(windows)]
pub use discovery::{CONTROL_INTERFACE_GUID, DeviceInterface, discover_present_interfaces};
pub use format::{PcmFormatError, decode_interleaved, encode_interleaved};
#[cfg(windows)]
pub use pcm::{PcmCompletion, PcmOwner, ResidualPcm};
pub use pcm_bridge::{PcmBoundaryError, PcmMicrophoneBridge, PcmPlaybackBridge};
pub use pcm_slots::PcmTicket;
pub use protocol::{
    ABI_VERSION, CAP_AUDIO, CAP_CREATE_DEFERRED, CAP_PCM, CAP_POLICY_STAGED, CAP_RAW_PDO,
    CAP_STREAMS, CAPABILITIES_SIZE, CREATE_SIZE, Capabilities, Channels, ENDPOINT_REQUEST_SIZE,
    EndpointKey, EndpointSnapshot, FORMAT_FLOAT32, FORMAT_PCM16, GATE_REQUEST_SIZE,
    IOCTL_CAPABILITIES, IOCTL_CREATE, IOCTL_QUERY, IOCTL_READ_PCM, IOCTL_REMOVE, IOCTL_SET_GATE,
    IOCTL_WRITE_PCM, Intent, MAX_ENDPOINTS, MAX_NAME_UNITS, MAX_PACKET_FRAMES, MAX_PCM_BYTES,
    MAX_STREAMS_PER_PIN, PCM_HEADER_SIZE, PcmPacketStamp, PcmShape, PdoState, ProtocolError,
    REQUEST_SLOTS, RuntimePdoToken, SAMPLE_RATE, SNAPSHOT_SIZE, SampleFormat, StableEndpointId,
    StreamState, capabilities_request, create_request, endpoint_request, gate_request,
};

#[cfg(test)]
mod tests;
