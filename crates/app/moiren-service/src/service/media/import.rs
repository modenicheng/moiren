//! Import adapter: connects the pure scan walk in [`super::scan`] to the
//! engine's container probe and the playlist [`Track`] type, plus the small
//! helpers the service loop needs around imports (missing-file checks and
//! batch pre-processing). Control side only — every call here may touch the
//! file system, but nothing runs on the audio thread.

use std::path::{Path, PathBuf};

use moiren_engine::media::MediaError;
use moiren_engine::media::probe::{MediaInfo, probe_path};

use super::{
    MAX_TRACKS, ProbeResult, ScanLimits, ScanOutcome, Track, is_supported_extension,
    same_track_path, scan_paths,
};

/// Verdict for one file: the supported-extension pre-filter runs first (a
/// `.txt` is never opened, let alone probed), then the engine probe decides.
///
/// Mapping rules:
/// - `Ok(info)`: the length rounds to whole seconds, half up
///   ([`whole_seconds`]); a file with no trustworthy length stays `None`.
/// - `NotFound | Io | Corrupt` → `Unreadable`. `NotFound` and `Io` are
///   transport failures; `Corrupt` means the container was recognized but its
///   data is broken, so the file is unusable either way. The summary counts
///   all three as read failures, keeping "broken file" distinct from
///   "format we cannot play".
/// - `Unsupported | Rate` → `Unsupported`: no enabled reader or codec handles
///   this, or its sample rate is outside the pipeline's range.
pub fn classify(path: &Path) -> ProbeResult {
    if !is_supported_extension(path) {
        return ProbeResult::Unsupported;
    }
    match probe_path(path) {
        Ok(info) => ProbeResult::Ok {
            duration_secs: whole_seconds(info),
        },
        Err(MediaError::NotFound | MediaError::Io | MediaError::Corrupt) => ProbeResult::Unreadable,
        Err(MediaError::Unsupported | MediaError::Rate) => ProbeResult::Unsupported,
    }
}

/// The probed length rounded to whole seconds, half up: `(frames + rate/2) /
/// rate`. A file whose container advertises no length and one with a zero
/// sample rate (nothing to divide by) both stay unknown, matching the UI's
/// `—` instead of a fabricated number.
fn whole_seconds(info: MediaInfo) -> Option<u64> {
    let frames = info.duration_frames?;
    let rate = u64::from(info.sample_rate);
    if rate == 0 {
        return None;
    }
    Some((frames + rate / 2) / rate)
}

/// Scan a mix of user-picked files and directories into playlist tracks.
/// Extension filter and engine probe decide per file (see [`classify`]);
/// every accepted file becomes a [`Track`] with an absolutized path and a
/// title derived from the file name.
pub fn scan_import(paths: &[PathBuf], limits: ScanLimits) -> ScanOutcome<Track> {
    scan_paths(paths, limits, classify, |path, _stem, duration_secs| {
        // `Track::from_path` re-derives the title from the path and cuts
        // over-long names on a character boundary, so the scan's stem is
        // redundant here.
        Track::from_path(&path, duration_secs)
    })
}

/// Indexes (ascending) of tracks whose file is no longer there. Only a
/// `std::fs::metadata` existence check — no file is opened — because this
/// runs in the service loop and must stay cheap.
pub fn missing_indexes(tracks: &[Track]) -> Vec<usize> {
    tracks
        .iter()
        .enumerate()
        .filter(|(_, track)| std::fs::metadata(&track.path).is_err())
        .map(|(index, _)| index)
        .collect()
}

/// Pre-processing before a scanned batch is merged into a playlist: drops
/// tracks whose path is already in `existing` or repeats inside the batch
/// (the same case-insensitive rule the scan and the `AddTracks` edit use),
/// and caps the kept remainder so `existing` plus the batch never exceeds
/// [`MAX_TRACKS`]. Returns the kept tracks in order, the number dropped as
/// duplicates, and the number dropped over capacity, so the caller can
/// report both counts instead of silently losing files.
pub fn dedupe_and_cap(existing: &[Track], incoming: Vec<Track>) -> (Vec<Track>, usize, usize) {
    let mut deduped = 0;
    let mut capped = 0;
    let mut kept = Vec::new();
    for track in incoming {
        // Checked against the evolving batch too, so a path repeated inside
        // the batch is skipped with its first copy — the same semantics the
        // `AddTracks` edit applies when it inserts the result.
        // The explicit `&Track` keeps inference independent of how the
        // expression is folded, matching the `AddTracks` edit's own check.
        let duplicate = existing
            .iter()
            .any(|current: &Track| same_track_path(&current.path, &track.path))
            || kept
                .iter()
                .any(|current: &Track| same_track_path(&current.path, &track.path));
        if duplicate {
            deduped += 1;
        } else if existing.len() + kept.len() >= MAX_TRACKS {
            capped += 1;
        } else {
            kept.push(track);
        }
    }
    (kept, deduped, capped)
}

#[cfg(test)]
#[path = "import_tests.rs"]
mod tests;
