//! Decoding of media files into source-rate interleaved f32 (control side).
//!
//! Wraps a symphonia format reader and codec decoder around the same probed
//! container that [`super::probe`] validates, and exposes a pull API: every
//! [`Decoder::next_chunk`] call appends a bounded number of interleaved frames
//! at the source sample rate into a caller-owned buffer. All allocation
//! happens here, on the control side; nothing in this module runs on the
//! audio thread. The conversion staging buffer is reused across packets and
//! only grows when a larger packet appears.
use std::io::ErrorKind;

use symphonia::core::audio::{SampleBuffer, SignalSpec};
use symphonia::core::codecs::{Decoder as SymphoniaDecoder, DecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatReader, SeekMode, SeekTo};
use symphonia::core::io::MediaSource;
use symphonia::core::units::{Time, TimeBase};

use super::MediaError;
use super::probe::{self, MediaInfo, map_symphonia_error};

/// Decode attempts allowed on a stream that has never decoded a single
/// packet. Bounded so a stream that is corrupt from the start surfaces
/// [`MediaError::Corrupt`] instead of silently scanning to EOF while
/// masquerading as empty audio; healthy streams produce audio on their first
/// packets.
const COLD_DECODE_FAILURE_LIMIT: u32 = 8;

/// The result of one [`Decoder::next_chunk`] call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decoded {
    /// The stream is exhausted; nothing was appended.
    Eof,
    /// A batch was appended. `frames` counts the frames appended by this
    /// call; `channels` and `sample_rate` are the actual values of that
    /// batch, which a mid-stream layout change may differ from the probed
    /// ones.
    Frames {
        frames: usize,
        channels: usize,
        sample_rate: u32,
    },
}

/// Decoded audio of one packet still waiting in the staging buffer; `offset`
/// frames from its head were already handed out (a seek skip, or a previous
/// `next_chunk` that hit its frame budget mid-packet).
struct Pending {
    frames: usize,
    channels: usize,
    sample_rate: u32,
    offset: usize,
}

/// A decoder state machine for one opened track. Output is interleaved f32 at
/// the source sample rate; every allocation happens on the control side.
pub struct Decoder {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn SymphoniaDecoder>,
    track_id: u32,
    /// The track's timestamp units, needed to translate frame indices for
    /// [`Decoder::seek_frames`]. `None` means one tick per frame.
    time_base: Option<TimeBase>,
    info: MediaInfo,
    /// Interleaved conversion staging for the packet held in `pending`.
    sample_buf: Option<SampleBuffer<f32>>,
    /// Frame capacity the current `sample_buf` was allocated with; doubles
    /// on growth so steady streams never reallocate per packet.
    sample_buf_frames: u64,
    pending: Option<Pending>,
    /// Set once the reader reported end-of-stream; every later `next_chunk`
    /// answers `Eof` without touching the reader again.
    eof: bool,
    /// Whether any packet ever decoded successfully (the warm marker for the
    /// cold-failure limit).
    ever_decoded: bool,
    /// Consecutive decode failures on a stream that has never decoded.
    cold_failures: u32,
}

/// Grows the reusable conversion staging buffer so it fits `frames` frames of
/// `spec`, doubling the previous allocation. A free function instead of a
/// method so it can touch only the staging fields while a decoded
/// `AudioBufferRef` still borrows the decoder field.
fn grow_sample_buffer(
    sample_buf: &mut Option<SampleBuffer<f32>>,
    sample_buf_frames: &mut u64,
    frames: usize,
    spec: SignalSpec,
) {
    // Widen `usize` -> `u64` losslessly; packet frame counts never approach
    // either limit.
    let frames = frames as u64;
    // Double over the largest packet seen so far: steady-state streams never
    // reallocate, and a single oversized packet grows the buffer at most
    // once.
    let duration = frames.max(sample_buf_frames.saturating_mul(2)).max(1);
    *sample_buf = Some(SampleBuffer::<f32>::new(duration, spec));
    *sample_buf_frames = duration;
}

impl Decoder {
    /// Takes over `source` (memory or file), probes it and builds the codec
    /// decoder for its first audio track.
    pub fn new(source: Box<dyn MediaSource>) -> Result<Self, MediaError> {
        let opened = probe::open_format(source)?;
        let decoder = symphonia::default::get_codecs()
            .make(&opened.codec_params, &DecoderOptions::default())
            .map_err(|err| map_symphonia_error(&err))?;
        Ok(Self {
            format: opened.format,
            decoder,
            track_id: opened.track_id,
            time_base: opened.codec_params.time_base,
            info: opened.info,
            sample_buf: None,
            sample_buf_frames: 0,
            pending: None,
            eof: false,
            ever_decoded: false,
            cold_failures: 0,
        })
    }

    /// The probed summary this decoder was built from.
    pub fn info(&self) -> MediaInfo {
        self.info
    }

    /// Decodes one or more packets, appending interleaved f32 frames at the
    /// source sample rate to `out`, until at least `max_frames` frames were
    /// appended this call or the stream ends. The returned `channels` and
    /// `sample_rate` are the actual values of the appended batch: when a
    /// packet's layout differs from the batch's, the batch stops there and
    /// that packet stays pending, so the next call reports its layout
    /// truthfully instead of tearing interleaved frames.
    ///
    /// A zero `max_frames` consumes no packets and reports an empty batch
    /// with the probed parameters. After EOF, every further call keeps
    /// returning `Decoded::Eof`.
    ///
    /// Undecodeable packets are skipped, following symphonia's per-packet
    /// recovery contract; a stream that has never decoded anything is
    /// reported as `Corrupt` after a bounded number of attempts.
    pub fn next_chunk(
        &mut self,
        out: &mut Vec<f32>,
        max_frames: usize,
    ) -> Result<Decoded, MediaError> {
        // EOF is sticky: the reader must not be touched again.
        if self.eof {
            return Ok(Decoded::Eof);
        }
        if max_frames == 0 {
            return Ok(Decoded::Frames {
                frames: 0,
                channels: self.info.channels,
                sample_rate: self.info.sample_rate,
            });
        }
        let mut appended = 0usize;
        // Layout of the first source that actually appended into `out` this
        // call; a batch never mixes two different layouts.
        let mut batch: Option<(usize, u32)> = None;
        loop {
            if appended >= max_frames {
                let (channels, sample_rate) =
                    batch.expect("batch recorded whenever frames were appended");
                return Ok(Decoded::Frames {
                    frames: appended,
                    channels,
                    sample_rate,
                });
            }
            // Hand out what is already decoded before pulling new packets.
            if self.pending.is_some() {
                let pending = self.pending.as_mut().expect("checked above");
                let take = (pending.frames - pending.offset).min(max_frames - appended);
                let channels = pending.channels;
                let rate = pending.sample_rate;
                let start = pending.offset * channels;
                let staged = self
                    .sample_buf
                    .as_ref()
                    .expect("pending audio is staged in the sample buffer")
                    .samples();
                out.extend_from_slice(&staged[start..start + take * channels]);
                pending.offset += take;
                appended += take;
                if batch.is_none() {
                    batch = Some((channels, rate));
                }
                // The borrow of `pending` ends here, so the option can be
                // cleared below.
                let consumed = pending.offset == pending.frames;
                if consumed {
                    self.pending = None;
                }
                continue;
            }
            let packet = match self.format.next_packet() {
                Ok(packet) => packet,
                Err(SymphoniaError::IoError(err)) if err.kind() == ErrorKind::UnexpectedEof => {
                    // Symphonia reports a clean end of stream as an
                    // UnexpectedEof IO error. Per the contract this is a
                    // normal EOF: return the batch appended so far, or Eof
                    // when nothing was appended, and keep answering Eof.
                    self.eof = true;
                    if appended == 0 {
                        return Ok(Decoded::Eof);
                    }
                    let (channels, sample_rate) =
                        batch.expect("batch recorded whenever frames were appended");
                    return Ok(Decoded::Frames {
                        frames: appended,
                        channels,
                        sample_rate,
                    });
                }
                Err(err) => return Err(map_symphonia_error(&err)),
            };
            // Covers, lyrics and other non-audio tracks carry no frames for
            // this pipeline; skip them without decoding.
            if packet.track_id() != self.track_id {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(audio) => {
                    let frames = audio.frames();
                    // Any successful decode ends the cold-failure probe,
                    // even an empty one.
                    self.ever_decoded = true;
                    self.cold_failures = 0;
                    if frames == 0 {
                        continue;
                    }
                    let spec = *audio.spec();
                    let channels = spec.channels.count();
                    // The decoded buffer is the delivery truth: decoders own
                    // their gapless packet trims (the MP3 decoder applies
                    // trim_start/trim_end to its output before returning),
                    // so the buffer's frame count already matches the
                    // trimmed packet duration and must not be trimmed again.
                    let needed = frames.saturating_mul(channels);
                    if !self
                        .sample_buf
                        .as_ref()
                        .is_some_and(|buf| buf.capacity() >= needed)
                    {
                        // `audio` still borrows the decoder field; the
                        // helper touches only the staging fields, so the
                        // disjoint borrows are fine.
                        grow_sample_buffer(
                            &mut self.sample_buf,
                            &mut self.sample_buf_frames,
                            frames,
                            spec,
                        );
                    }
                    let staged = self.sample_buf.as_mut().expect("sample buffer grown");
                    staged.copy_interleaved_ref(audio);
                    self.pending = Some(Pending {
                        frames,
                        channels,
                        sample_rate: spec.rate,
                        offset: 0,
                    });
                    // Stop the batch before mixing layouts; the packet stays
                    // pending and the next call reports its actual layout.
                    if let Some((batch_channels, batch_rate)) = batch
                        && (batch_channels != channels || batch_rate != spec.rate)
                    {
                        return Ok(Decoded::Frames {
                            frames: appended,
                            channels: batch_channels,
                            sample_rate: batch_rate,
                        });
                    }
                }
                Err(SymphoniaError::DecodeError(_) | SymphoniaError::IoError(_)) => {
                    // Symphonia documents decode failures as per-packet
                    // recoverable: the packet is discarded and decoding
                    // continues with the next one. A stream that has never
                    // decoded anything and keeps failing is corrupt rather
                    // than empty, so report that after the bounded probe.
                    if !self.ever_decoded {
                        self.cold_failures += 1;
                        if self.cold_failures > COLD_DECODE_FAILURE_LIMIT {
                            return Err(MediaError::Corrupt);
                        }
                    }
                    continue;
                }
                Err(err) => return Err(map_symphonia_error(&err)),
            }
        }
    }

    /// Seeks to `frame`, in source-rate frames. Symphonia seeks with
    /// `SeekMode::Accurate` to the nearest addressable point at or before
    /// the target, then packets are decoded and discarded up to the target;
    /// the first packet that reaches past it is staged with the target-
    /// aligned skip so the next `next_chunk` resumes exactly at `frame`.
    ///
    /// The discard is bounded: at most `frame - landing point` frames pass
    /// through the decoder, and every loop iteration either advances the
    /// stream or ends it. Seeking past the end parks the decoder at EOF; the
    /// next `next_chunk` reports `Eof`.
    pub fn seek_frames(&mut self, frame: u64) -> Result<(), MediaError> {
        let target = self.frame_to_timestamp(frame);
        let seeked = self
            .format
            .seek(
                SeekMode::Accurate,
                SeekTo::TimeStamp {
                    ts: target,
                    track_id: self.track_id,
                },
            )
            .map_err(|err| map_symphonia_error(&err))?;
        // Symphonia requires decoders to be reset after any seek: the packet
        // stream resumes at an arbitrary codec state boundary.
        self.decoder.reset();
        self.pending = None;
        self.eof = false;
        self.cold_failures = 0;
        // Accurate seeks land at or before the requested position. Track the
        // resume position in source-rate frames: exact on the common
        // 1/sample-rate time base, and rounded below one frame otherwise.
        let mut position = self.timestamp_to_frames(seeked.actual_ts);
        loop {
            let packet = match self.format.next_packet() {
                Ok(packet) => packet,
                Err(SymphoniaError::IoError(err)) if err.kind() == ErrorKind::UnexpectedEof => {
                    // The stream ended while discarding: park at EOF and let
                    // `next_chunk` report it.
                    self.eof = true;
                    return Ok(());
                }
                Err(err) => return Err(map_symphonia_error(&err)),
            };
            if packet.track_id() != self.track_id {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(audio) => {
                    let frames = audio.frames();
                    if frames == 0 {
                        continue;
                    }
                    let frames64 = frames as u64;
                    if position.saturating_add(frames64) > frame {
                        // The target falls inside this packet: stage its
                        // audio and skip exactly up to the target on the
                        // next `next_chunk`. A reader that lands past the
                        // target despite `Accurate` skips nothing rather
                        // than underflowing.
                        let spec = *audio.spec();
                        let channels = spec.channels.count();
                        let needed = frames.saturating_mul(channels);
                        if !self
                            .sample_buf
                            .as_ref()
                            .is_some_and(|buf| buf.capacity() >= needed)
                        {
                            grow_sample_buffer(
                                &mut self.sample_buf,
                                &mut self.sample_buf_frames,
                                frames,
                                spec,
                            );
                        }
                        let skip = usize::try_from(frame.saturating_sub(position))
                            .unwrap_or(usize::MAX)
                            .min(frames);
                        let staged = self.sample_buf.as_mut().expect("sample buffer grown");
                        staged.copy_interleaved_ref(audio);
                        self.pending = Some(Pending {
                            frames,
                            channels,
                            sample_rate: spec.rate,
                            offset: skip,
                        });
                        return Ok(());
                    }
                    // The whole packet lies before the target: discard it.
                    position += frames64;
                }
                Err(SymphoniaError::DecodeError(_) | SymphoniaError::IoError(_)) => {
                    // Broken packets before the target are skipped like in
                    // the decode loop; the target region may still be sound.
                    continue;
                }
                Err(err) => return Err(map_symphonia_error(&err)),
            }
        }
    }

    /// Converts a source-rate frame index into the track's timestamp units.
    /// Most audio containers count one tick per frame (1/sample_rate); MP4
    /// tracks carry their own timescale, so the conversion goes through the
    /// reader's time base when one is advertised.
    fn frame_to_timestamp(&self, frame: u64) -> u64 {
        let rate = u64::from(self.info.sample_rate);
        match self.time_base {
            Some(time_base) => time_base.calc_timestamp(Time {
                seconds: frame / rate,
                frac: (frame % rate) as f64 / rate as f64,
            }),
            // No time base advertised: audio demuxers count in frames.
            None => frame,
        }
    }

    /// Inverse of [`Self::frame_to_timestamp`], rounding to the nearest
    /// frame; the error stays below one frame for any sane time base and is
    /// exact for 1/sample_rate.
    fn timestamp_to_frames(&self, timestamp: u64) -> u64 {
        match self.time_base {
            Some(time_base) => {
                let time = time_base.calc_time(timestamp);
                let rate = f64::from(self.info.sample_rate);
                time.seconds
                    .saturating_mul(u64::from(self.info.sample_rate))
                    // The fractional part is non-negative and below one
                    // second, so the product rounds into `[0, rate)`.
                    .saturating_add((time.frac * rate).round() as u64)
            }
            None => timestamp,
        }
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
    const TRUNCATED_MP3: &[u8] = include_bytes!("../../tests/fixtures/media/truncated-440-8k.mp3");

    const RATE: u32 = 8_000;
    const TONE_HZ: f64 = 440.0;
    /// ±15 Hz on the recovered frequency.
    const FREQ_TOLERANCE: f64 = 15.0;
    /// The fixtures render the tone at 2048/32768 = 0.0625 full scale (the
    /// fixture README's "0.5" does not match the rendered files); a correct
    /// decode preserves that amplitude within 25%.
    const AMP_NOMINAL: f64 = 0.0625;
    const AMP_RANGE: std::ops::RangeInclusive<f64> = 0.046_875..=0.078_125;
    /// Expected decoded totals, in source-rate frames. wav/flac/ogg carry
    /// exactly the 2.0 s tone; mp3 lands there because the MP3 decoder
    /// applies the gapless packet trims (encoder delay 1105 and padding 175
    /// of the raw 30 MPEG frames, 17280) to its own output. The m4a stream
    /// decodes raw — 17 AAC packets of 1024 frames — because the isomp4
    /// reader provides no trim information for the container's edit list.
    const DECODE_CASES: [(&str, &[u8], u64, u64); 5] = [
        ("wav", WAV, 16_000, 800),
        ("flac", FLAC, 16_000, 800),
        ("mp3", MP3, 16_000, 800),
        ("ogg", OGG, 16_000, 800),
        ("m4a", M4A, 17_408, 1_024),
    ];

    /// The cases this build runs. Under Miri the Ogg case is left out:
    /// Symphonia's Vorbis codebook setup derives a count from `powf` plus
    /// `floor` (the specification's float formula) and asserts the exact
    /// integer, while Miri deliberately perturbs libm results by several
    /// ULP, so a perfect-power entry count trips that assertion. The
    /// perturbation is a Miri artifact, not a decoder defect.
    fn cases() -> impl Iterator<Item = (&'static str, &'static [u8], u64, u64)> {
        DECODE_CASES
            .iter()
            .filter(|(name, ..)| !(cfg!(miri) && *name == "ogg"))
            .copied()
    }

    /// Wraps fixture bytes in an in-memory seekable source.
    fn source(bytes: &[u8]) -> Box<dyn MediaSource> {
        Box::new(Cursor::new(bytes.to_vec()))
    }

    /// A standard PCM s16 mono WAV holding `frames` of silence, built in
    /// memory. End-of-stream behaviour does not depend on the length, so the
    /// sticky-EOF test uses a quarter second of it instead of the 2 s fixture:
    /// Miri decodes at about a millisecond per frame.
    fn silent_wav_bytes(frames: usize) -> Vec<u8> {
        let data_len = frames * 2;
        let mut out = Vec::with_capacity(44 + data_len);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_len as u32).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes()); // PCM
        out.extend_from_slice(&1u16.to_le_bytes()); // mono
        out.extend_from_slice(&RATE.to_le_bytes());
        out.extend_from_slice(&(RATE * 2).to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&(data_len as u32).to_le_bytes());
        out.resize(44 + data_len, 0);
        out
    }

    /// Decodes a whole stream in `max_frames`-frame batches. Returns the
    /// batch layout of the first batch, the total frame count and all
    /// samples.
    fn decode_all(decoder: &mut Decoder, max_frames: usize) -> ((usize, u32), u64, Vec<f32>) {
        let mut out = Vec::new();
        let mut batch = None;
        loop {
            match decoder
                .next_chunk(&mut out, max_frames)
                .expect("clean fixture decodes")
            {
                Decoded::Eof => break,
                Decoded::Frames {
                    channels,
                    sample_rate,
                    ..
                } => {
                    batch.get_or_insert((channels, sample_rate));
                }
            }
        }
        let (channels, sample_rate) = batch.expect("a decodable fixture produced frames");
        let total = (out.len() / channels) as u64;
        ((channels, sample_rate), total, out)
    }

    /// Single-bin DFT (Goertzel) amplitude of `freq_hz`.
    fn goertzel_amplitude(samples: &[f32], rate: u32, freq_hz: f64) -> f64 {
        let n = samples.len() as f64;
        let omega = 2.0 * std::f64::consts::PI * freq_hz / f64::from(rate);
        let coeff = 2.0 * omega.cos();
        let (mut s1, mut s2) = (0.0, 0.0);
        for &sample in samples {
            let s0 = f64::from(sample) + coeff * s1 - s2;
            s2 = s1;
            s1 = s0;
        }
        let power = s1 * s1 + s2 * s2 - coeff * s1 * s2;
        2.0 * power.sqrt() / n
    }

    /// Frequency (integer Hz) with the strongest single-bin amplitude in
    /// `low_hz..=high_hz`.
    fn dominant_frequency(samples: &[f32], rate: u32, low_hz: f64, high_hz: f64) -> f64 {
        let mut best_freq = low_hz;
        let mut best_amp = 0.0;
        let mut freq = low_hz;
        while freq <= high_hz {
            let amp = goertzel_amplitude(samples, rate, freq);
            if amp > best_amp {
                best_amp = amp;
                best_freq = freq;
            }
            freq += 1.0;
        }
        best_freq
    }

    /// Trims codec warm-up and padding from both ends before spectral
    /// assertions. All fixtures are mono.
    fn interior(samples: &[f32]) -> &[f32] {
        const TRIM_FRAMES: usize = 2_048;
        assert!(
            samples.len() > 2 * TRIM_FRAMES,
            "stream too short to trim: {}",
            samples.len()
        );
        &samples[TRIM_FRAMES..samples.len() - TRIM_FRAMES]
    }

    /// The whole-stream verdicts below drain every fixture to its end, which
    /// makes them native-only: Miri interprets a third-party codec at about a
    /// millisecond per frame, so one of them costs minutes inside a CI Miri
    /// job that already spends half of its hour on the rest of the engine
    /// suite. Miri keeps this smoke test instead: every format opens, survives
    /// a zero-frame budget and hands out its leading frames.
    #[test]
    fn every_playlist_format_hands_out_leading_frames_after_a_zero_budget_call() {
        for (name, bytes, ..) in cases() {
            let mut decoder =
                Decoder::new(source(bytes)).unwrap_or_else(|err| panic!("{name} opens: {err}"));
            // A zero-frame budget reports the batch layout and appends
            // nothing, without consuming the stream.
            let mut out = Vec::new();
            assert_eq!(
                decoder.next_chunk(&mut out, 0),
                Ok(Decoded::Frames {
                    frames: 0,
                    channels: 1,
                    sample_rate: RATE,
                }),
                "{name} zero-frame budget"
            );
            assert!(out.is_empty(), "{name} zero-frame budget appends nothing");
            // One bounded batch is enough to prove the codec runs.
            let mut layout = None;
            while out.is_empty() {
                match decoder
                    .next_chunk(&mut out, 1_024)
                    .unwrap_or_else(|err| panic!("{name} decodes: {err}"))
                {
                    Decoded::Eof => panic!("{name} produced no frames"),
                    Decoded::Frames {
                        channels,
                        sample_rate,
                        ..
                    } => layout = Some((channels, sample_rate)),
                }
            }
            assert_eq!(layout, Some((1, RATE)), "{name} batch layout");
            assert!(out.iter().all(|s| s.is_finite()), "{name} samples finite");
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "decodes whole codec streams: minutes under Miri")]
    fn decode_drains_every_playlist_format_to_its_expected_total_frame_count() {
        for (name, bytes, expected, tolerance) in cases() {
            let mut decoder =
                Decoder::new(source(bytes)).unwrap_or_else(|err| panic!("{name} opens: {err}"));
            let info = decoder.info();
            assert_eq!(info.channels, 1, "{name} channels");
            assert_eq!(info.sample_rate, RATE, "{name} sample rate");
            // A batch size that crosses codec packet boundaries forces many
            // staging-buffer handovers.
            let ((channels, sample_rate), total, samples) = decode_all(&mut decoder, 997);
            assert_eq!((channels, sample_rate), (1, RATE), "{name} batch layout");
            assert!(
                total.abs_diff(expected) <= tolerance,
                "{name} decoded {total} frames, expected {expected} ±{tolerance}"
            );
            assert!(
                samples.iter().all(|s| s.is_finite()),
                "{name} samples finite"
            );
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "decodes whole codec streams: minutes under Miri")]
    fn decoded_tone_keeps_440hz_and_the_fixture_amplitude_in_every_format() {
        for (name, bytes, ..) in cases() {
            let mut decoder =
                Decoder::new(source(bytes)).unwrap_or_else(|err| panic!("{name} opens: {err}"));
            let (_, _, samples) = decode_all(&mut decoder, 1_000);
            let body = interior(&samples);
            let peak = dominant_frequency(body, RATE, TONE_HZ - 20.0, TONE_HZ + 20.0);
            assert!(
                (peak - TONE_HZ).abs() <= FREQ_TOLERANCE,
                "{name} dominant frequency {peak} Hz"
            );
            let amplitude = goertzel_amplitude(body, RATE, TONE_HZ);
            assert!(
                AMP_RANGE.contains(&amplitude),
                "{name} amplitude {amplitude}, expected {AMP_NOMINAL} ±25%"
            );
        }
    }

    #[test]
    fn next_chunk_keeps_reporting_eof_after_the_stream_ends() {
        let mut decoder = Decoder::new(source(&silent_wav_bytes(2_000))).expect("short wav opens");
        let (_, total, _) = decode_all(&mut decoder, 777);
        assert_eq!(total, 2_000, "the short stream decoded in full first");
        // The EOF verdict is sticky and appends nothing further.
        for _ in 0..3 {
            let mut out = Vec::new();
            assert_eq!(decoder.next_chunk(&mut out, 1_000), Ok(Decoded::Eof));
            assert!(out.is_empty(), "EOF calls append nothing");
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "decodes whole codec streams: minutes under Miri")]
    fn zero_frame_budget_reports_an_empty_batch_without_consuming_the_stream() {
        let mut decoder = Decoder::new(source(FLAC)).expect("flac opens");
        let mut out = Vec::new();
        assert_eq!(
            decoder.next_chunk(&mut out, 0),
            Ok(Decoded::Frames {
                frames: 0,
                channels: 1,
                sample_rate: RATE,
            })
        );
        assert!(out.is_empty());
        // The stream position is untouched: the full length still decodes.
        let (_, total, _) = decode_all(&mut decoder, 8_000);
        assert!(
            total.abs_diff(16_000) <= 800,
            "full length decoded after a zero-frame call: {total}"
        );
    }

    #[test]
    #[cfg_attr(miri, ignore = "decodes whole codec streams: minutes under Miri")]
    fn seeking_to_the_middle_keeps_the_tone_playing_in_every_format() {
        for (name, bytes, ..) in cases() {
            let mut decoder =
                Decoder::new(source(bytes)).unwrap_or_else(|err| panic!("{name} opens: {err}"));
            decoder
                .seek_frames(8_000)
                .unwrap_or_else(|err| panic!("{name} seeks: {err}"));
            let ((channels, sample_rate), total, samples) = decode_all(&mut decoder, 1_000);
            assert_eq!(
                (channels, sample_rate),
                (1, RATE),
                "{name} layout after seek"
            );
            assert!(total > 0, "{name} decodes after the seek");
            // The remainder covers the second half of the tone; only the
            // audio identity is asserted, not the exact frame count, which
            // carries codec packet granularity.
            let body = interior(&samples);
            let peak = dominant_frequency(body, RATE, TONE_HZ - 20.0, TONE_HZ + 20.0);
            assert!(
                (peak - TONE_HZ).abs() <= FREQ_TOLERANCE,
                "{name} dominant frequency {peak} Hz after seek"
            );
            let amplitude = goertzel_amplitude(body, RATE, TONE_HZ);
            assert!(
                AMP_RANGE.contains(&amplitude),
                "{name} amplitude {amplitude} after seek"
            );
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "decodes whole codec streams: minutes under Miri")]
    fn truncated_mp3_decodes_to_the_end_without_panicking_or_nan() {
        let mut decoder = Decoder::new(source(TRUNCATED_MP3)).expect("truncated mp3 opens");
        let mut out = Vec::new();
        loop {
            // Both a clean EOF and a `Corrupt` verdict on the truncated tail
            // are acceptable; anything else is not.
            match decoder.next_chunk(&mut out, 1_000) {
                Ok(Decoded::Eof) | Err(MediaError::Corrupt) => break,
                Ok(Decoded::Frames { .. }) => {}
                Err(err) => panic!("unexpected error from a truncated stream: {err:?}"),
            }
        }
        assert!(!out.is_empty(), "the intact prefix decoded");
        assert!(
            out.iter().all(|s| s.is_finite()),
            "truncated decode produced no NaN"
        );
    }
}
