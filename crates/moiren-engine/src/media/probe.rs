//! Container and stream probing for media files (control side).
//!
//! Opens a [`MediaSource`], identifies the container with symphonia's probe,
//! selects the first track that actually carries an audio codec, and
//! validates the parameters the rest of the pipeline needs. [`probe_source`]
//! only reports that summary; the decoder in [`super::decode`] opens the very
//! same way via [`open_format`], so probe and decode always report the same
//! truth. Everything here runs on the control side and never touches the
//! audio thread.
use std::io::ErrorKind;
use std::path::Path;

use symphonia::core::codecs::{CODEC_TYPE_AAC, CODEC_TYPE_NULL, CodecParameters};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, FormatReader};
use symphonia::core::io::{MediaSource, MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

use super::MediaError;
use crate::processor::builtin::MAX_CHANNELS;

/// Pipeline-accepted sample-rate bounds. Identical to the resampler's gate in
/// [`super::resample`], so anything the probe accepts can feed the pipeline.
const MIN_SAMPLE_RATE: u32 = 8_000;
const MAX_SAMPLE_RATE: u32 = 384_000;

/// Summary of the first audio-coded track of a media file, in the track's own
/// (source) sample rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaInfo {
    pub channels: usize,
    pub sample_rate: u32,
    /// Total frames at the source sample rate; `None` when neither container
    /// nor codec advertises a trustworthy length (the UI shows `—`).
    pub duration_frames: Option<u64>,
}

/// Maps a symphonia failure onto the closed [`MediaError`] vocabulary.
///
/// `Unsupported` means "no enabled reader or codec can handle this";
/// `Corrupt` means "the container was recognized but its bytes violate it".
/// Symphonia raises `DecodeError`/`LimitError` only once a demuxer or decoder
/// has taken the stream (the marker scan reports a plain `Unsupported` when
/// it finds nothing), so those two are corrupt-data verdicts. `SeekError` and
/// the non-NotFound IO kinds are transport-shaped failures on an already
/// opened source, so they land on `Io`.
pub(super) fn map_symphonia_error(error: &SymphoniaError) -> MediaError {
    match error {
        SymphoniaError::IoError(err) => match err.kind() {
            ErrorKind::NotFound => MediaError::NotFound,
            // Permission denied, sharing violations, device errors: the
            // source exists but could not be read.
            _ => MediaError::Io,
        },
        // No registered container matched, or the codec inside a recognized
        // container is not enabled in this build.
        SymphoniaError::Unsupported(_) => MediaError::Unsupported,
        // The demuxer or decoder hit malformed data or a safety guardrail
        // while parsing a stream it had already accepted.
        SymphoniaError::DecodeError(_) | SymphoniaError::LimitError(_) => MediaError::Corrupt,
        // Seeking is a positioned read on a recognized container; an
        // unseekable source or out-of-range target is an access failure.
        SymphoniaError::SeekError(_) => MediaError::Io,
        // Symphonia requests a reader rebuild on mid-stream track churn,
        // which the media pipeline does not perform.
        SymphoniaError::ResetRequired => MediaError::Unsupported,
    }
}

/// AAC channel count from the track's AudioSpecificConfig. Symphonia's MP4
/// reader publishes no channel count for AAC tracks — the count lives in
/// this config, which is also what the AAC decoder reads — so the probe
/// derives it from the same bytes instead of rejecting the track.
fn aac_channels(extra_data: Option<&[u8]>) -> Option<usize> {
    let data = extra_data?;
    // MSB-first bit slice of the config head; `None` past the end of the
    // data, which callers treat as an unknown count.
    let read_bits = |start: usize, count: usize| -> Option<u64> {
        let mut value = 0u64;
        for bit in start..start + count {
            let byte = u64::from(*data.get(bit / 8)?);
            value = (value << 1) | ((byte >> (7 - bit % 8)) & 1);
        }
        Some(value)
    };
    // 5-bit audio object type, 4-bit sampling frequency index (index 0xF
    // introduces a 24-bit explicit frequency), then the 4-bit channel
    // configuration.
    let _object_type = read_bits(0, 5)?;
    let freq_index = read_bits(5, 4)?;
    let channels = read_bits(if freq_index == 0xF { 33 } else { 9 }, 4)?;
    // Configuration 0 maps channels through a program config element inside
    // the stream, and values above 7 are reserved; both stay unknown to the
    // probe and let the decoder's own report decide.
    match channels {
        1..=7 => Some(channels as usize),
        _ => None,
    }
}

/// A container opened far enough to decode: the format reader itself, the
/// selected track's identity and codec parameters, and the probe summary.
pub(super) struct OpenedFormat {
    pub(super) format: Box<dyn FormatReader>,
    pub(super) track_id: u32,
    pub(super) codec_params: CodecParameters,
    pub(super) info: MediaInfo,
}

/// Detects the container in `source`, selects the first track that carries an
/// actual audio codec, and validates the parameters the pipeline needs.
/// Shared by [`probe_source`] and the decoder so both report the same truth.
pub(super) fn open_format(source: Box<dyn MediaSource>) -> Result<OpenedFormat, MediaError> {
    // All five playlist formats carry unambiguous start-of-stream markers,
    // so no extension/MIME hint is needed and mislabeled files still open.
    // Gapless support makes readers report content-accurate lengths and
    // packet trim information (MP3 would otherwise advertise the raw length
    // including encoder delay and padding).
    let format_options = FormatOptions {
        enable_gapless: true,
        ..FormatOptions::default()
    };
    let stream = MediaSourceStream::new(source, MediaSourceStreamOptions::default());
    let probed = symphonia::default::get_probe()
        .format(
            &Hint::new(),
            stream,
            &format_options,
            &MetadataOptions::default(),
        )
        .map_err(|err| map_symphonia_error(&err))?;

    // Containers may list data or cover tracks with a null codec; the first
    // track that actually carries an audio codec wins.
    let track = probed
        .format
        .tracks()
        .iter()
        .find(|track| track.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or(MediaError::Unsupported)?;
    let params = &track.codec_params;

    // Symphonia's MP4 reader publishes no channel count for AAC tracks, so
    // the count is derived from the track's AudioSpecificConfig; every
    // other track publishes it directly. A track that ends up with zero
    // channels, or more than the pipeline accepts, cannot be framed into
    // interleaved output.
    let channels = match params.channels {
        Some(mask) => mask.count(),
        None if params.codec == CODEC_TYPE_AAC => {
            aac_channels(params.extra_data.as_deref()).unwrap_or(0)
        }
        None => 0,
    };
    if channels == 0 || channels > MAX_CHANNELS {
        return Err(MediaError::Unsupported);
    }
    // A track without a sample rate cannot be validated, so it fails the
    // same gate as an out-of-range one.
    let sample_rate = params.sample_rate.unwrap_or(0);
    if !(MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).contains(&sample_rate) {
        return Err(MediaError::Rate);
    }

    let info = MediaInfo {
        channels,
        sample_rate,
        // Trust only the container's advertised length; containers that
        // learn their length only at end-of-stream (or never) report `None`
        // and the UI shows `—` instead of a fabricated number.
        duration_frames: params.n_frames,
    };
    // Copy the borrowed track data out before moving the reader into the
    // result.
    let track_id = track.id;
    let codec_params = params.clone();
    Ok(OpenedFormat {
        format: probed.format,
        track_id,
        codec_params,
        info,
    })
}

/// Probes an already-opened in-memory or file source. Only container headers
/// and track parameters are read; audio frames are never decoded.
pub fn probe_source(source: Box<dyn MediaSource>) -> Result<MediaInfo, MediaError> {
    open_format(source).map(|opened| opened.info)
}

/// Probes the file at `path`. A missing file reports [`MediaError::NotFound`];
/// an existing but unreadable source (permissions, sharing conflict) reports
/// `Io`.
pub fn probe_path(path: &Path) -> Result<MediaInfo, MediaError> {
    let file = std::fs::File::open(path).map_err(|err| match err.kind() {
        ErrorKind::NotFound => MediaError::NotFound,
        _ => MediaError::Io,
    })?;
    probe_source(Box::new(file))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    // Fixtures are embedded so the suite stays free of filesystem access
    // (Miri-friendly per the module brief); paths are relative to this file.
    const WAV: &[u8] = include_bytes!("../../tests/fixtures/media/tone-440-8k-2s.wav");
    const FLAC: &[u8] = include_bytes!("../../tests/fixtures/media/tone-440-8k-2s.flac");
    const MP3: &[u8] = include_bytes!("../../tests/fixtures/media/tone-440-8k-2s.mp3");
    const OGG: &[u8] = include_bytes!("../../tests/fixtures/media/tone-440-8k-2s.ogg");
    const M4A: &[u8] = include_bytes!("../../tests/fixtures/media/tone-440-8k-2s.m4a");

    /// Expected probed length per fixture, in source-rate frames, with a
    /// tolerance. wav/flac/ogg and mp3 (under gapless trimming) carry exactly
    /// the 2.0 s tone. The m4a container stores mdhd.duration = 17024, which
    /// includes one AAC priming frame (1024): symphonia 0.5.5's isomp4
    /// reader ignores the edit list that would trim it, so the honest probed
    /// value carries the priming frame; the tolerance covers one AAC frame.
    const PROBE_CASES: [(&str, &[u8], u64, u64); 5] = [
        ("wav", WAV, 16_000, 800),
        ("flac", FLAC, 16_000, 800),
        ("mp3", MP3, 16_000, 800),
        ("ogg", OGG, 16_000, 800),
        ("m4a", M4A, 17_024, 1_024),
    ];

    /// Wraps fixture bytes in an in-memory seekable source.
    fn source(bytes: &[u8]) -> Box<dyn MediaSource> {
        Box::new(Cursor::new(bytes.to_vec()))
    }

    #[test]
    fn probe_reports_mono_8khz_and_the_container_length_for_all_five_playlist_formats() {
        for (name, bytes, expected, tolerance) in PROBE_CASES {
            // See `decode::tests::cases`: probing parses the Vorbis setup
            // header, where Miri's perturbed float math trips a sanity
            // assertion on a perfect-power entry count.
            if cfg!(miri) && name == "ogg" {
                continue;
            }
            let info =
                probe_source(source(bytes)).unwrap_or_else(|err| panic!("{name} probes: {err}"));
            assert_eq!(info.channels, 1, "{name} channels");
            assert_eq!(info.sample_rate, 8_000, "{name} sample rate");
            let frames = info
                .duration_frames
                .unwrap_or_else(|| panic!("{name} advertises a length"));
            assert!(
                frames.abs_diff(expected) <= tolerance,
                "{name} duration {frames} frames, expected {expected} ±{tolerance}"
            );
        }
    }

    #[test]
    fn probe_rejects_non_media_bytes_as_unsupported() {
        // Long enough to cover a real file's header region; plain prose
        // contains no container markers (no 0xFF sync bytes, no RIFF/fLaC/
        // OggS/ftyp/ID3 tags), so the marker scan must fail cleanly.
        let text = "Moiren media probe fixture: plain prose, no audio container here. ".repeat(64);
        assert_eq!(
            probe_source(source(text.as_bytes())),
            Err(MediaError::Unsupported)
        );
    }

    #[test]
    #[cfg_attr(
        miri,
        ignore = "opening a file needs host filesystem access outside Miri isolation"
    )]
    fn probe_path_reports_a_missing_file_as_not_found() {
        let missing = Path::new("tests/fixtures/media/absent-tone-440-8k-2s.wav");
        assert_eq!(probe_path(missing), Err(MediaError::NotFound));
    }
}
