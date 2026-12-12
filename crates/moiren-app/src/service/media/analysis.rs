//! Offline track analysis for the media console: the decoded cover pixels,
//! the normalized waveform peaks, the artist tag, and the bounded LRU cache
//! they live in. Everything here is plain in-memory data and pure lookups;
//! the file decoding itself runs on the analysis job lane (see
//! `service::managed::analysis`), never on the service thread.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::{MediaState, same_track_path};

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

impl PartialEq for TrackAnalysis {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}
impl Eq for TrackAnalysis {}

/// One finished job's cargo, crossing from the job thread to the service loop.
#[derive(Debug)]
pub struct AnalysisOutcome {
    pub path: PathBuf,
    pub artist: Option<String>,
    pub peaks: Vec<u8>,
    pub cover: Option<CoverPixels>,
}

/// Bounded least-recently-used cache of analyzed tracks, keyed by track path
/// (Windows-case-insensitive, matching the playlist's track identity).
#[derive(Debug, Default)]
pub struct AnalysisCache {
    /// Most recently used last; never longer than [`Self::CAP`].
    entries: Vec<(PathBuf, Arc<TrackAnalysis>)>,
    next_id: u64,
    /// Publish token: bumped on every insert so the service loop knows a
    /// snapshot carrying the new analysis is due.
    epoch: u64,
}

impl AnalysisCache {
    pub const CAP: usize = 48;

    /// The cached analysis for `path`, if any. Does not count as a use.
    pub fn get(&self, path: &Path) -> Option<Arc<TrackAnalysis>> {
        let (_, analysis) = self
            .entries
            .iter()
            .find(|(known, _)| same_track_path(known, path))?;
        Some(Arc::clone(analysis))
    }

    /// Inserts (or replaces) the analysis for `path` and makes it the most
    /// recent; evicts the least recently used entries beyond [`Self::CAP`].
    /// A fresh id tags every insert, so a replaced entry reads as changed to
    /// snapshot comparisons even for byte-identical content.
    pub fn insert(
        &mut self,
        path: PathBuf,
        artist: Option<String>,
        peaks: Vec<u8>,
        cover: Option<CoverPixels>,
    ) -> Arc<TrackAnalysis> {
        let analysis = Arc::new(TrackAnalysis {
            id: self.next_id,
            artist,
            peaks: peaks.into(),
            cover: cover.map(Arc::new),
        });
        self.next_id = self.next_id.wrapping_add(1);
        self.epoch = self.epoch.wrapping_add(1);
        self.entries
            .retain(|(known, _)| !same_track_path(known, &path));
        self.entries.push((path, Arc::clone(&analysis)));
        while self.entries.len() > Self::CAP {
            self.entries.remove(0);
        }
        analysis
    }

    /// Bumps on every insert: the publish token that tells the loop a
    /// snapshot is due.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }
}

/// The track a node's console shows: the highlighted track of the active
/// list. `None` when the highlight names nothing (no active list, absent or
/// out-of-range index) — there is then nothing to analyze or to decorate.
pub fn console_path(media: &MediaState, current: Option<usize>) -> Option<&Path> {
    media
        .active()
        .and_then(|list| list.tracks.get(current?))
        .map(|track| track.path.as_path())
}

/// Largest cover the decoder accepts on a side, in pixels. The tile shows
/// the art at a fraction of this; the limit keeps a crafted or absurd scan
/// from allocating gigabytes before it is ever scaled down.
const MAX_COVER_SIDE: u32 = 4096;

/// Decodes embedded cover bytes and center-crops them to a [`COVER_SIZE`]
/// square. `None` for bytes the image decoders reject, that decode to
/// nothing, or that exceed [`MAX_COVER_SIDE`] on a side.
pub fn decode_cover(data: &[u8]) -> Option<CoverPixels> {
    let mut reader = image::ImageReader::new(Cursor::new(data))
        .with_guessed_format()
        .ok()?;
    // Strict limits, checked before the pixel buffer is allocated: a few
    // MiB of compressed data can declare tens of thousands of pixels a
    // side. The allocation bound covers 16-bit sources, which are wider
    // than RGBA8 before the conversion below.
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_COVER_SIDE);
    limits.max_image_height = Some(MAX_COVER_SIDE);
    limits.max_alloc = Some(u64::from(MAX_COVER_SIDE) * u64::from(MAX_COVER_SIDE) * 2 * 4);
    reader.limits(limits);
    let decoded = reader.decode().ok()?;
    let rgba = decoded.to_rgba8();
    let (width, height) = (rgba.width(), rgba.height());
    if width == 0 || height == 0 {
        return None;
    }
    // Center crop: the largest square the art offers, biased toward the
    // left/top when the art is not exactly square. `to_image` materializes
    // the crop because `resize` wants a plain view type, not `SubImage`.
    let side = width.min(height);
    let square =
        image::imageops::crop_imm(&rgba, (width - side) / 2, (height - side) / 2, side, side)
            .to_image();
    let resized = image::imageops::resize(
        &square,
        COVER_SIZE,
        COVER_SIZE,
        image::imageops::FilterType::Triangle,
    );
    Some(CoverPixels {
        width: resized.width(),
        height: resized.height(),
        rgba: resized.into_raw(),
    })
}

#[cfg(test)]
#[path = "analysis_tests.rs"]
mod tests;
