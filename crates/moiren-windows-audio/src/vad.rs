//! Windows VAD transport integration: the provider/lifecycle adapter and the
//! endpoint-name evidence reader live here because they own Win32 resources
//! and the virtual-owner boundary. The ABI v2 wire contract, the control
//! client and the PCM owner live in moiren-vad-protocol; this module re-exports
//! only the items the adapter and its external consumers (service, app,
//! examples) use. Protocol-only constants stay reachable from
//! moiren-vad-protocol rather than widening this crate's public surface.

#[cfg(any(windows, test))]
mod endpoint_name;

#[cfg(windows)]
mod provider;

#[cfg(windows)]
pub use endpoint_name::{VadEndpointNameObservation, VadEndpointNameTarget};
pub use moiren_vad_protocol::vad::PcmTicket;
#[cfg(windows)]
pub use moiren_vad_protocol::vad::{ControlClient, DeviceInterface, discover_present_interfaces};
#[cfg(windows)]
pub use moiren_vad_protocol::vad::{PcmCompletion, PcmOwner};
pub use moiren_vad_protocol::vad::{decode_interleaved, encode_interleaved};
#[cfg(windows)]
pub use provider::WindowsVadProvider;

pub use moiren_vad_protocol::vad::{
    Capabilities, Channels, EndpointKey, EndpointSnapshot, Intent, MAX_PACKET_FRAMES,
    PcmPacketStamp, PdoState, RuntimePdoToken, SampleFormat, StableEndpointId, StreamState,
};

#[cfg(any(windows, test))]
pub(crate) use moiren_vad_protocol::vad::MAX_ENDPOINTS;
#[cfg(windows)]
pub(crate) use moiren_vad_protocol::vad::{
    ClientError, PcmMicrophoneBridge, PcmPlaybackBridge, REQUEST_SLOTS, ResidualPcm, SAMPLE_RATE,
    create_request,
};
