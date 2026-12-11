//! One-shot offline track analysis for the playlist (control side).
//!
//! [`read_tags`] reads a track's title, artist and embedded cover bytes from
//! the container's metadata, and [`analyze_peaks`] decodes a whole track once
//! into a fixed number of normalized waveform peaks. Both are run once per
//! track on a control-side worker and then cached; nothing here ever runs on
//! the audio thread.
//!
//! Tag freshness follows symphonia's demuxer contract: some containers only
//! queue their newest metadata revision once the first packets pass through
//! the reader, so the reader is given a bounded chance (`MAX_METADATA_PACKETS`
//! packets) to deliver it before the tags are taken as final. Metadata read by
//! the probe itself (a start-of-file ID3v2 tag ahead of an MP3 stream) lives
//! on the probe result rather than the format reader, so both logs are
//! harvested.
use std::io::ErrorKind;
use std::path::Path;

use symphonia::core::formats::FormatOptions;
use symphonia::core::io::{MediaSource, MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::{
    Metadata, MetadataOptions, MetadataRevision, StandardTagKey, StandardVisualKey, Value, Visual,
};
use symphonia::core::probe::{Hint, ProbeResult};

use super::MediaError;
use super::decode::{Decoded, Decoder};
use super::probe::map_symphonia_error;

/// Packets the tag reader may consume to let a deferred metadata revision
/// land. A tags-only read never decodes, so this stays cheap; the bound keeps
/// a hostile container from turning a tag read into a whole-file scan.
const MAX_METADATA_PACKETS: usize = 4;

/// Longest tag string kept, cut on a character boundary. Everything longer is
/// decoration the playlist cannot show anyway.
const MAX_TAG_BYTES: usize = 256;

/// Largest embedded cover kept. Bigger art is dropped (not an error): a
/// playlist thumbnail does not need it and it would dominate the cache.
const MAX_COVER_BYTES: usize = 8 * 1024 * 1024;

/// Raw embedded cover art: the encoded image bytes exactly as the container
/// stores them. Decoding to pixels is the caller's job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverArt {
    /// The container's MIME type for the image, when it declared one.
    pub mime_type: Option<String>,
    pub data: Vec<u8>,
}

/// The tags a playlist shows. Every string is already cut to a sane length
/// on a character boundary; absent tags are `None`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TrackTags {
    pub title: Option<String>,
    /// The artist, falling back to the album artist when the track names none.
    pub artist: Option<String>,
    /// The front cover: the visual keyed `FrontCover` when the container
    /// says which one that is, else the first image visual.
    pub cover: Option<CoverArt>,
}

/// Reads the track's tags and cover from an opened source (control side).
pub fn read_tags(source: Box<dyn MediaSource>) -> Result<TrackTags, MediaError> {
    let mut probed = open_for_tags(source)?;
    let mut tags = TrackTags::default();
    // Metadata the probe read itself (an ID3v2 tag ahead of the first MPEG
    // frame, for instance) is attached to the probe result; the MPEG reader
    // never republishes it, so it would be lost if only the reader's log were
    // harvested.
    if let Some(revision) = probed.metadata.get().and_then(newest_revision) {
        tags = tags_from_revision(&revision);
    }
    let mut format = probed.format;
    // Container-native metadata (FLAC blocks and MP4 atoms parse at open,
    // Vorbis comments ride the first Ogg pages).
    if let Some(revision) = newest_revision(format.metadata()) {
        tags = tags_from_revision(&revision);
    }
    for _ in 0..MAX_METADATA_PACKETS {
        // Any error ends the scan: a clean end of stream because nothing
        // newer can arrive, a damaged container because the tags read so far
        // are the container's own and still worth returning — a file the
        // playlist cannot decode keeps its cover and artist.
        if format.next_packet().is_err() {
            break;
        }
        // A revision queued by these packets is the container's newest one;
        // take it and stop scanning.
        let mut log = format.metadata();
        if !log.is_latest()
            && let Some(revision) = log.skip_to_latest()
        {
            tags = tags_from_revision(revision);
            break;
        }
    }
    Ok(tags)
}

/// Like [`read_tags`] for the file at `path` (missing → `NotFound`, unreadable → `Io`).
pub fn read_tags_path(path: &Path) -> Result<TrackTags, MediaError> {
    read_tags(open_file(path)?)
}

/// Decodes the whole source and returns `columns` normalized peaks (0..=255),
/// each the loudest sample of its slice of the track, the loudest slice of the
/// track reading 255. A silent track reads all zeros. `columns == 0` returns an
/// empty vector.
pub fn analyze_peaks(source: Box<dyn MediaSource>, columns: usize) -> Result<Vec<u8>, MediaError> {
    let mut decoder = Decoder::new(source)?;
    let mut peaks = PeakAccumulator::default();
    // Reused decode buffer, drained with the same batch size as the playback
    // session's worker so the two paths behave identically.
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match decoder.next_chunk(&mut buf, DECODE_FRAMES) {
            Ok(Decoded::Eof) => break,
            // The batch's own channel count is the truth: a mid-stream layout
            // change must not tear the interleaved framing.
            Ok(Decoded::Frames { channels, .. }) => peaks.push_interleaved(&buf, channels),
            Err(err) => return Err(err),
        }
    }
    Ok(peaks.finish(columns))
}

/// Like [`analyze_peaks`] for the file at `path`.
pub fn analyze_peaks_path(path: &Path, columns: usize) -> Result<Vec<u8>, MediaError> {
    analyze_peaks(open_file(path)?, columns)
}

/// Opens `path` for a one-shot analysis. A missing file reports
/// [`MediaError::NotFound`]; an existing but unreadable source reports `Io`,
/// matching [`super::probe::probe_path`].
fn open_file(path: &Path) -> Result<Box<dyn MediaSource>, MediaError> {
    let file = std::fs::File::open(path).map_err(|err| match err.kind() {
        ErrorKind::NotFound => MediaError::NotFound,
        _ => MediaError::Io,
    })?;
    Ok(Box::new(file))
}

/// Detects the container in `source` without the playback pipeline's codec
/// gates: a tags-only read must still succeed for files whose audio track the
/// pipeline would reject. Unlike [`super::probe::open_format`], the probe's
/// own metadata log is kept and returned alongside the reader.
fn open_for_tags(source: Box<dyn MediaSource>) -> Result<ProbeResult, MediaError> {
    // Same options as the playback path, so tags and decode always agree on
    // what the container is.
    let format_options = FormatOptions {
        enable_gapless: true,
        ..FormatOptions::default()
    };
    let stream = MediaSourceStream::new(source, MediaSourceStreamOptions::default());
    symphonia::default::get_probe()
        .format(
            &Hint::new(),
            stream,
            &format_options,
            &MetadataOptions::default(),
        )
        .map_err(|err| map_symphonia_error(&err))
}

/// The newest revision currently queued in `log`, if the log holds any.
fn newest_revision(mut log: Metadata<'_>) -> Option<MetadataRevision> {
    if log.is_latest() {
        log.current().cloned()
    } else {
        log.skip_to_latest().cloned()
    }
}

/// Extracts the playlist's title, artist and cover from one revision.
fn tags_from_revision(revision: &MetadataRevision) -> TrackTags {
    TrackTags {
        title: string_tag(revision, StandardTagKey::TrackTitle).map(fit_tag_bytes),
        artist: string_tag(revision, StandardTagKey::Artist)
            .or_else(|| string_tag(revision, StandardTagKey::AlbumArtist))
            .map(fit_tag_bytes),
        cover: cover_from_visuals(revision.visuals()),
    }
}

/// The first non-empty string value tagged `key` in the revision. Tags that
/// carry the key with another value type (binary, numbers) are skipped, not
/// errors.
fn string_tag(revision: &MetadataRevision, key: StandardTagKey) -> Option<&str> {
    revision
        .tags()
        .iter()
        .find_map(|tag| match (&tag.std_key, &tag.value) {
            (Some(tag_key), Value::String(text)) if *tag_key == key && !text.is_empty() => {
                Some(text.as_str())
            }
            _ => None,
        })
}

/// Cuts `text` to at most [`MAX_TAG_BYTES`] without splitting a character, so
/// a hostile tag can never surface a torn UTF-8 sequence to the UI.
fn fit_tag_bytes(text: &str) -> String {
    if text.len() <= MAX_TAG_BYTES {
        return text.to_owned();
    }
    let mut end = MAX_TAG_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// Picks the cover per the playlist's priority: the container-designated
/// front cover, else the first visual that looks like an image. An oversized
/// pick is dropped entirely (returning `None`), which keeps the cache bounded
/// instead of silently substituting a smaller, unintended image.
fn cover_from_visuals(visuals: &[Visual]) -> Option<CoverArt> {
    let chosen = visuals
        .iter()
        .find(|visual| visual.usage == Some(StandardVisualKey::FrontCover))
        .or_else(|| visuals.iter().find(|visual| is_image(visual)))?;
    if chosen.data.len() > MAX_COVER_BYTES {
        return None;
    }
    // An absent MIME type is stored as the empty string; report it as `None`
    // instead of a fake type.
    let mime_type = if chosen.media_type.is_empty() {
        None
    } else {
        Some(chosen.media_type.clone())
    };
    Some(CoverArt {
        mime_type,
        data: chosen.data.to_vec(),
    })
}

/// Whether a visual's MIME type names an image or was never declared. Some
/// ID3 writers store a bare "PNG"/"JPEG" instead of a proper type; those do
/// not match and fall behind declared images, which is the safe order.
fn is_image(visual: &Visual) -> bool {
    visual.media_type.is_empty() || visual.media_type.starts_with("image/")
}

/// Frames per peak bucket, at the source sample rate. One second at the
/// playlist's common 48 kHz; a whole hour fits in about 650 KB of buckets.
const BUCKET_FRAMES: usize = 1024;

/// Decode batch size for whole-track analysis, matching the playback
/// session's worker (`session::DECODE_FRAMES`).
const DECODE_FRAMES: usize = 4096;

/// Streaming peak extraction for interleaved f32 audio: feed the decoded
/// chunks in order, then `finish` resamples the bucket peaks onto `columns`.
#[derive(Debug, Default)]
pub struct PeakAccumulator {
    /// Closed buckets, one peak (the loudest absolute sample) per
    /// `BUCKET_FRAMES` frames.
    buckets: Vec<f32>,
    /// Peak of the frames accumulated into the not-yet-closed bucket.
    partial_peak: f32,
    /// Frames already accumulated into the partial bucket.
    partial_frames: usize,
}

impl PeakAccumulator {
    /// Folds interleaved frames (`channels` samples per frame) into the
    /// buckets they span; a trailing partial frame is ignored. The bucket is
    /// the loudest absolute sample across every channel in it.
    pub fn push_interleaved(&mut self, samples: &[f32], channels: usize) {
        // A zero channel count divides the sample stream into no frames at
        // all; fold nothing rather than divide by zero.
        if channels == 0 {
            return;
        }
        for frame in samples.chunks_exact(channels) {
            // `f32::max` ignores NaN operands, so a corrupt NaN sample reads
            // as silence instead of poisoning the bucket.
            let peak = frame
                .iter()
                .fold(0.0f32, |max, &sample| max.max(sample.abs()));
            if peak > self.partial_peak {
                self.partial_peak = peak;
            }
            self.partial_frames += 1;
            if self.partial_frames == BUCKET_FRAMES {
                self.buckets.push(self.partial_peak);
                self.partial_peak = 0.0;
                self.partial_frames = 0;
            }
        }
    }

    /// The peaks resampled onto `columns` columns and normalized to 0..=255.
    pub fn finish(mut self, columns: usize) -> Vec<u8> {
        if columns == 0 {
            return Vec::new();
        }
        // The trailing partial bucket still counts: a track shorter than one
        // bucket is a single bucket, not silence.
        if self.partial_frames > 0 {
            self.buckets.push(self.partial_peak);
            self.partial_peak = 0.0;
            self.partial_frames = 0;
        }
        let mut peaks = vec![0u8; columns];
        // No audio at all reads as silence, like an all-zero track.
        if self.buckets.is_empty() {
            return peaks;
        }
        let loudest = self
            .buckets
            .iter()
            .fold(0.0f32, |max, &bucket| max.max(bucket));
        if loudest <= 0.0 {
            return peaks;
        }
        // Column `i` covers the buckets from `i*B/columns` up to, and
        // including, the bucket `(i+1)*B/columns` rounds into; the ceiling
        // stop makes buckets that two columns touch count for both, and with
        // more columns than buckets adjacent columns repeat one bucket. The
        // stop never exceeds `B` because `(i+1) <= columns`.
        let (total, span) = (self.buckets.len() as u64, columns as u64);
        for (column, peak) in peaks.iter_mut().enumerate() {
            let index = column as u64;
            let start = (index * total / span) as usize;
            let stop = ((index + 1) * total).div_ceil(span) as usize;
            let loudest_in_column = self.buckets[start..stop]
                .iter()
                .fold(0.0f32, |max, &bucket| max.max(bucket));
            // The ratio is in 0..=1, so the rounded product fits `u8`; the
            // loudest column lands exactly on 255.
            *peak = (loudest_in_column / loudest * 255.0).round() as u8;
        }
        peaks
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    // Fixtures are embedded so the suite stays free of filesystem access;
    // paths are relative to this file.
    const WAV: &[u8] = include_bytes!("../../tests/fixtures/media/tone-440-8k-2s.wav");
    const FLAC: &[u8] = include_bytes!("../../tests/fixtures/media/tone-440-8k-2s.flac");
    const MP3: &[u8] = include_bytes!("../../tests/fixtures/media/tone-440-8k-2s.mp3");
    const OGG: &[u8] = include_bytes!("../../tests/fixtures/media/tone-440-8k-2s.ogg");
    const M4A: &[u8] = include_bytes!("../../tests/fixtures/media/tone-440-8k-2s.m4a");

    const CASES: [(&str, &[u8]); 5] = [
        ("wav", WAV),
        ("flac", FLAC),
        ("mp3", MP3),
        ("ogg", OGG),
        ("m4a", M4A),
    ];

    /// A valid 1x1 RGBA PNG, embedded verbatim so the cover test asserts the
    /// exact byte round-trip the container promised.
    const COVER_PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x78, 0xDA, 0x63, 0x60,
        0x00, 0x82, 0xFF, 0x00, 0x01, 0x05, 0x01, 0x00, 0xBF, 0x98, 0x5B, 0x35, 0x00, 0x00, 0x00,
        0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    const TITLE: &str = "Sine Peak";
    const ARTIST: &str = "Moiren Test Band";
    const ALBUM_ARTIST: &str = "Moiren Compilation";
    const COVER_MIME: &str = "image/png";

    /// Wraps fixture bytes in an in-memory seekable source.
    fn source(bytes: &[u8]) -> Box<dyn MediaSource> {
        Box::new(Cursor::new(bytes.to_vec()))
    }

    /// One ID3v2.3 frame: 4-byte identifier, plain big-endian body size, no
    /// flags.
    fn id3v2_frame(id: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut frame = Vec::with_capacity(10 + body.len());
        frame.extend_from_slice(id);
        frame.extend_from_slice(&(body.len() as u32).to_be_bytes());
        frame.extend_from_slice(&0u16.to_be_bytes());
        frame.extend_from_slice(body);
        frame
    }

    /// A Latin-1 text frame body: one encoding byte, the text, the null
    /// terminator.
    fn id3v2_text_body(text: &str) -> Vec<u8> {
        let mut body = Vec::with_capacity(2 + text.len());
        body.push(0x00);
        body.extend_from_slice(text.as_bytes());
        body.push(0x00);
        body
    }

    /// An APIC (attached picture) frame body: Latin-1, a null-terminated
    /// MIME type, picture type 0x03 (front cover), an empty null-terminated
    /// description, then the raw image bytes.
    fn id3v2_apic_body() -> Vec<u8> {
        let mut body = Vec::new();
        body.push(0x00);
        body.extend_from_slice(COVER_MIME.as_bytes());
        body.push(0x00);
        body.push(0x03);
        body.push(0x00);
        body.extend_from_slice(COVER_PNG);
        body
    }

    /// The tag size field counts only the frames and is stored synchsafe
    /// (big-endian 7-bit groups) so no byte can read as 0xFF.
    fn id3v2_synchsafe_size(size: usize) -> [u8; 4] {
        let size = size as u32;
        [
            ((size >> 21) & 0x7f) as u8,
            ((size >> 14) & 0x7f) as u8,
            ((size >> 7) & 0x7f) as u8,
            (size & 0x7f) as u8,
        ]
    }

    /// The MP3 fixture's MPEG payload. The fixture itself opens with a
    /// tag-only ID3v2 header (an encoder name); the synthetic tag must
    /// replace it, not stack behind it, because the probe chains both tags
    /// and the newer, emptier revision would win.
    fn mp3_mpeg_payload() -> &'static [u8] {
        // The header's size field is synchsafe: four big-endian 7-bit groups.
        let size = ((MP3[6] as usize) << 21)
            | ((MP3[7] as usize) << 14)
            | ((MP3[8] as usize) << 7)
            | (MP3[9] as usize);
        let payload = &MP3[10 + size..];
        // The payload must start at a real MPEG frame sync, not more tag.
        assert_eq!(payload[0], 0xff, "stripped fixture starts at a frame sync");
        payload
    }

    /// An MP3 carrying an ID3v2.3 tag ahead of its first frame: the probe
    /// chains the tag into its own metadata log before instantiating the
    /// MPEG reader, which is exactly where a real-world tagged MP3 keeps
    /// its tags.
    fn tagged_mp3_bytes(frames: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
        let bodies: Vec<Vec<u8>> = frames
            .iter()
            .map(|(id, body)| id3v2_frame(id, body))
            .collect();
        let frames_size: usize = bodies.iter().map(|body| body.len()).sum();
        let payload = mp3_mpeg_payload();
        let mut out = Vec::with_capacity(10 + frames_size + payload.len());
        out.extend_from_slice(b"ID3");
        out.extend_from_slice(&[0x03, 0x00, 0x00]);
        out.extend_from_slice(&id3v2_synchsafe_size(frames_size));
        for body in bodies {
            out.extend_from_slice(&body);
        }
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn push_interleaved_buckets_the_loudest_absolute_sample_per_1024_frames() {
        // The brief's small-array scenario at real bucket width: bucket 0 is
        // quiet except one 0.5 frame, bucket 1 carries the loud -1.0 frame,
        // so normalization reads 0.5 as 128 and 1.0 as 255.
        let mut samples = vec![0.0f32; 1025];
        samples[1] = 0.5;
        samples[1024] = -1.0;
        let mut accumulator = PeakAccumulator::default();
        accumulator.push_interleaved(&samples, 1);
        assert_eq!(accumulator.finish(2), vec![128, 255]);
    }

    #[test]
    fn finish_repeats_buckets_when_columns_exceed_the_bucket_count() {
        let accumulator = PeakAccumulator {
            buckets: vec![0.5, 1.0],
            ..PeakAccumulator::default()
        };
        // Four columns over two buckets: each bucket serves two adjacent
        // columns.
        assert_eq!(accumulator.finish(4), vec![128, 128, 255, 255]);
    }

    #[test]
    fn finish_maps_equal_peaks_to_equal_columns_and_the_loudest_to_255() {
        let accumulator = PeakAccumulator {
            buckets: vec![1.0, 1.0, 0.25],
            ..PeakAccumulator::default()
        };
        assert_eq!(accumulator.finish(3), vec![255, 255, 64]);
    }

    #[test]
    fn finish_reads_a_silent_track_as_all_zeros() {
        let accumulator = PeakAccumulator {
            buckets: vec![0.0; 4],
            ..PeakAccumulator::default()
        };
        assert_eq!(accumulator.finish(2), vec![0, 0]);
    }

    #[test]
    fn finish_of_an_empty_accumulator_reads_all_zeros() {
        assert_eq!(PeakAccumulator::default().finish(3), vec![0, 0, 0]);
    }

    #[test]
    fn finish_with_zero_columns_returns_an_empty_vector() {
        assert!(PeakAccumulator::default().finish(0).is_empty());
    }

    #[test]
    fn push_interleaved_ignores_a_trailing_partial_frame() {
        // Stereo: the first two samples are one frame peaking at 0.5; the
        // lone third sample is a torn frame and must not lift the peak (it
        // would normalize to 64, not 255).
        let mut accumulator = PeakAccumulator::default();
        accumulator.push_interleaved(&[0.0, 0.5, 2.0], 2);
        assert_eq!(accumulator.finish(1), vec![255]);
    }

    #[test]
    fn push_interleaved_with_zero_channels_folds_nothing() {
        let mut accumulator = PeakAccumulator::default();
        accumulator.push_interleaved(&[1.0, -1.0], 0);
        assert_eq!(accumulator.finish(1), vec![0]);
    }

    #[test]
    fn fit_tag_bytes_cuts_on_a_character_boundary_at_256_bytes() {
        assert_eq!(fit_tag_bytes("a".repeat(300).as_str()).len(), 256);
        // Exactly 256 bytes of two-byte characters survives untouched.
        assert_eq!(
            fit_tag_bytes("é".repeat(128).as_str()),
            "é".repeat(128),
            "a string already within the byte budget is kept whole"
        );
        // 258 bytes of two-byte characters cuts to 128 characters, not 129
        // torn ones.
        assert_eq!(
            fit_tag_bytes("é".repeat(129).as_str()),
            "é".repeat(128),
            "a multibyte string cuts on a character boundary"
        );
        // Byte 256 falls inside a four-byte character: the cut walks back to
        // the previous boundary.
        let text = format!("{}{}", "a".repeat(255), "😀".repeat(2));
        assert_eq!(fit_tag_bytes(&text), "a".repeat(255));
    }

    #[test]
    #[cfg_attr(miri, ignore = "decodes whole codec streams: minutes under Miri")]
    fn analyze_peaks_returns_a_full_normalized_column_set_for_every_playlist_format() {
        for (name, bytes) in CASES {
            let peaks = analyze_peaks(source(bytes), 64)
                .unwrap_or_else(|err| panic!("{name} analyzes: {err}"));
            assert_eq!(peaks.len(), 64, "{name} column count");
            assert!(
                peaks.iter().all(|&peak| peak > 0),
                "{name} every column carries the tone: {peaks:?}"
            );
            assert_eq!(
                peaks.iter().copied().max(),
                Some(255),
                "{name} the loudest column tops the scale: {peaks:?}"
            );
            assert_ne!(peaks[0], 0, "{name} first column is not silent");
            assert_ne!(peaks[63], 0, "{name} last column is not silent");
            let empty = analyze_peaks(source(bytes), 0)
                .unwrap_or_else(|err| panic!("{name} analyzes: {err}"));
            assert!(empty.is_empty(), "{name} zero columns reads empty");
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "whole-container probing is minutes under Miri")]
    fn read_tags_defaults_for_untagged_fixtures_in_every_playlist_format() {
        for (name, bytes) in CASES {
            let tags =
                read_tags(source(bytes)).unwrap_or_else(|err| panic!("{name} reads tags: {err}"));
            assert_eq!(tags, TrackTags::default(), "{name} carries no tags");
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "whole-container probing is minutes under Miri")]
    fn read_tags_extracts_title_artist_and_front_cover_from_a_tagged_mp3() {
        let bytes = tagged_mp3_bytes(&[
            (b"TIT2", id3v2_text_body(TITLE)),
            (b"TPE1", id3v2_text_body(ARTIST)),
            (b"APIC", id3v2_apic_body()),
        ]);
        let tags = read_tags(source(&bytes)).expect("tagged mp3 reads tags");
        assert_eq!(tags.title.as_deref(), Some(TITLE));
        assert_eq!(tags.artist.as_deref(), Some(ARTIST));
        let cover = tags.cover.expect("tagged mp3 carries a front cover");
        assert_eq!(cover.mime_type.as_deref(), Some(COVER_MIME));
        assert_eq!(cover.data, COVER_PNG);
    }

    #[test]
    #[cfg_attr(miri, ignore = "whole-container probing is minutes under Miri")]
    fn read_tags_falls_back_to_the_album_artist_when_the_track_names_none() {
        let bytes = tagged_mp3_bytes(&[
            (b"TIT2", id3v2_text_body(TITLE)),
            (b"TPE2", id3v2_text_body(ALBUM_ARTIST)),
        ]);
        let tags = read_tags(source(&bytes)).expect("tagged mp3 reads tags");
        assert_eq!(tags.title.as_deref(), Some(TITLE));
        assert_eq!(tags.artist.as_deref(), Some(ALBUM_ARTIST));
        assert_eq!(tags.cover, None, "a tag without pictures reads no cover");
    }

    #[test]
    #[cfg_attr(
        miri,
        ignore = "opening a file needs host filesystem access outside Miri isolation"
    )]
    fn tag_and_peak_entry_points_report_a_missing_file_as_not_found() {
        let missing = Path::new("tests/fixtures/media/absent-tone-440-8k-2s.wav");
        assert_eq!(read_tags_path(missing), Err(MediaError::NotFound));
        assert_eq!(analyze_peaks_path(missing, 64), Err(MediaError::NotFound));
    }
}
