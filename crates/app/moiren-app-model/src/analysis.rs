//! Analysis value types for the media console: the decoded cover pixels and
//! the immutable per-track analysis the card carries. The producing cache and
//! the decoding worker stay in the application service; the values are plain
//! data so cards and views can hold them without service involvement.

use std::sync::Arc;

/// Waveform columns the card paints; one analysis peak per column.
pub const WAVE_COLUMNS: usize = 240;
/// The longer side of a decoded cover, in pixels.
pub const COVER_SIZE: u32 = 128;

/// Decoded cover pixels: square, `COVER_SIZE × COVER_SIZE`, RGBA8 row-major.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverPixels {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Everything the console shows about one track beyond its list row.
/// Immutable once published; equality is by `id`, so snapshot comparisons
/// never walk the peak and pixel arrays.
#[derive(Debug)]
pub struct TrackAnalysis {
    id: u64,
    /// The artist tag (album artist as the fallback), absent for untagged files.
    pub artist: Option<String>,
    /// Normalized peaks (0..=255); empty when the file could not be analyzed.
    pub peaks: Arc<[u8]>,
    pub cover: Option<Arc<CoverPixels>>,
}

impl TrackAnalysis {
    /// Publishes one finished analysis under the caller's identity token.
    /// The producing cache allocates fresh `id`s per insert (a replaced
    /// entry reads as changed to snapshot comparisons even for
    /// byte-identical content), so construction stays on the service side.
    pub fn new(
        id: u64,
        artist: Option<String>,
        peaks: Arc<[u8]>,
        cover: Option<Arc<CoverPixels>>,
    ) -> Self {
        Self {
            id,
            artist,
            peaks,
            cover,
        }
    }
}

impl PartialEq for TrackAnalysis {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}
impl Eq for TrackAnalysis {}
