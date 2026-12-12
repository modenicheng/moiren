//! Windows VAD transport integration: the provider/lifecycle adapter and the
//! endpoint-name evidence reader live here because they own Win32 resources
//! and the virtual-owner boundary. The ABI v2 wire contract, the control
//! client and the PCM owner moved to moiren-vad-protocol; the item re-exports
//! below keep every `crate::vad::` path inside this crate, the public surface
//! for engine/app/examples, and the `moiren_windows_audio::vad::` paths stable.

#[cfg(any(windows, test))]
mod endpoint_name;

#[cfg(windows)]
mod provider;

#[cfg(windows)]
pub use endpoint_name::{VadEndpointNameObservation, VadEndpointNameTarget};
pub use moiren_vad_protocol::vad::PcmTicket;
#[cfg(windows)]
pub use moiren_vad_protocol::vad::{
    CONTROL_INTERFACE_GUID, DeviceInterface, discover_present_interfaces,
};
#[cfg(windows)]
pub use moiren_vad_protocol::vad::{ClientError, ControlClient};
pub use moiren_vad_protocol::vad::{PcmBoundaryError, PcmMicrophoneBridge, PcmPlaybackBridge};
#[cfg(windows)]
pub use moiren_vad_protocol::vad::{PcmCompletion, PcmOwner, ResidualPcm};
pub use moiren_vad_protocol::vad::{PcmFormatError, decode_interleaved, encode_interleaved};
#[cfg(windows)]
pub use provider::WindowsVadProvider;

pub use moiren_vad_protocol::vad::{
    ABI_VERSION, CAP_AUDIO, CAP_CREATE_DEFERRED, CAP_PCM, CAP_POLICY_STAGED, CAP_RAW_PDO,
    CAP_STREAMS, CAPABILITIES_SIZE, CREATE_SIZE, Capabilities, Channels, ENDPOINT_REQUEST_SIZE,
    EndpointKey, EndpointSnapshot, FORMAT_FLOAT32, FORMAT_PCM16, GATE_REQUEST_SIZE,
    IOCTL_CAPABILITIES, IOCTL_CREATE, IOCTL_QUERY, IOCTL_READ_PCM, IOCTL_REMOVE, IOCTL_SET_GATE,
    IOCTL_WRITE_PCM, Intent, MAX_ENDPOINTS, MAX_NAME_UNITS, MAX_PACKET_FRAMES, MAX_PCM_BYTES,
    MAX_STREAMS_PER_PIN, PCM_HEADER_SIZE, PcmPacketStamp, PcmShape, PdoState, ProtocolError,
    REQUEST_SLOTS, RuntimePdoToken, SAMPLE_RATE, SNAPSHOT_SIZE, SampleFormat, StableEndpointId,
    StreamState, capabilities_request, create_request, endpoint_request, gate_request,
};
