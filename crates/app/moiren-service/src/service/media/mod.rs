//! Media playlist domain wiring for the app service: the pure sequencer
//! (track continuation), per-node playback lines, the import scan logic and
//! the analysis cache. The persisted playlist values, the reversible
//! `MediaEdit` vocabulary and the card projections live in
//! `moiren-app-model`; this module glues them to the service runtime.
//! Everything here is control-side index and content bookkeeping over owned
//! data — no I/O, no locks, no audio thread involvement.

mod analysis;
mod card;
mod import;
mod playback;
mod scan;
mod sequencer;

pub use analysis::{AnalysisCache, AnalysisOutcome, console_path, decode_cover};
pub use card::{MediaAction, MediaImport, MediaImportSummary, MediaSnapshot};
pub use import::{classify, dedupe_and_cap, missing_indexes, scan_import};
pub use playback::{PlaybackLines, PlayerCommand, quantized_ms};
pub use scan::{ProbeResult, ScanLimits, ScanOutcome, is_supported_extension, scan_paths};
pub use sequencer::{Direction, ShuffleRng, ShuffleState, advance_on_finish, playable, step};
// The persisted playlist values, their validators and the card/analysis
// projections moved to moiren-app-model; these re-exports keep the
// `crate::service::media::` and `super::` paths stable for the service and
// the UI.
pub use moiren_app_model::{
    COVER_SIZE, CoverPixels, MAX_PLAYLIST_NAME, MAX_TITLE_BYTES, MAX_TRACKS, MediaCard, MediaEdit,
    MediaPhase, MediaState, PlayMode, Playlist, Track, TrackAnalysis, WAVE_COLUMNS,
    same_track_path,
};
