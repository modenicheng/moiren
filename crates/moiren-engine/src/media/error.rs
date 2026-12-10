//! Failure classes of the control-side media pipeline.

/// Why a media file could not be opened, probed or decoded.
///
/// Payload-free on purpose: the value is cloned into playback status
/// snapshots, compared in tests, and mapped to a fault-cause key by the UI, so
/// it stays `Copy + Eq`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum MediaError {
    /// No file exists at the requested path (deleted, moved or unmounted).
    #[error("media file not found")]
    NotFound,
    /// No enabled decoder recognises the container or the codec in it.
    #[error("unsupported media format")]
    Unsupported,
    /// The container was recognised but its data could not be decoded.
    #[error("corrupt media data")]
    Corrupt,
    /// The file exists but could not be read (permissions, sharing conflict).
    #[error("media i/o error")]
    Io,
    /// A sample rate outside the range the pipeline accepts.
    #[error("unsupported sample rate")]
    Rate,
}
