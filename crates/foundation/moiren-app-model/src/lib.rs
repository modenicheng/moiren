//! Pure value types shared by the application service, the project document
//! layer and the UI: session/export/recording intent, candidate node state,
//! playlist content and the snapshot card projections. Everything here is
//! owned data with plain validation — no GPUI, no Win32, no runtime service
//! handles — so persistence and presentation can depend on it in one
//! direction while the service keeps the runtime.
#![forbid(unsafe_code)]

pub mod analysis;
pub mod builtin;
pub mod card;
pub mod compressor;
pub mod exports;
pub mod graph;
pub mod latency;
pub mod media;
pub mod mixer;
pub mod model;
pub mod plugins;
pub mod recording;

pub use analysis::{COVER_SIZE, CoverPixels, TrackAnalysis, WAVE_COLUMNS};
pub use builtin::{BuiltinState, channel_weights};
pub use card::{MediaCard, MediaPhase};
pub use compressor::{CompressorParameter, CompressorState};
pub use exports::{
    ExportAuthorization, ExportDirection, ExportIntent, MAX_EXPORTS,
    validate_export_authorizations, validate_export_name_channels, validate_exports,
};
pub use graph::{
    GraphFault, GraphNodeState, GraphSubject, MIXER_INVALID, MONO_SWAP_ONLY_BALANCE,
    NODE_TINT_COUNT, validate_node_state,
};
pub use latency::AudioLatencyProfile;
pub use media::{
    MAX_PLAYLIST_NAME, MAX_TITLE_BYTES, MAX_TRACKS, MediaEdit, MediaState, PlayMode, Playlist,
    Track, same_track_path,
};
pub use mixer::{MixerModeLabel, MixerState};
pub use model::{
    DispatchError, InputSelection, PluginScanConfig, SessionSpec, valid_gain_pan, valid_plugin_path,
};
pub use plugins::PluginAssignment;
pub use recording::{RecordingCard, RecordingFormat, RecordingPhase};
