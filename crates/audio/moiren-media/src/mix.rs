//! Channel-count mapping for interleaved f32 audio (control side). Pure
//! sample plumbing: stateless and allocation-free apart from the caller's
//! own output vector growth. Tests live at module root instead of
//! `mod tests` because this file must compile standalone with `rustc --test`
//! without any cross-module paths.

/// Map interleaved audio frames from `in_channels` to `out_channels`,
/// appending the result to `out` and returning the number of appended
/// samples.
///
/// The policy is a product decision, kept in one place so every media node
/// converts channel counts identically:
///
/// - mono output: all input channels are averaged into one channel;
/// - mono input: the single channel is copied to every output channel;
/// - otherwise: the first `min(in_channels, out_channels)` channels are
///   copied in order, extra output channels are written as silence and
///   extra input channels are discarded.
///
/// Only whole frames are mapped: a trailing group smaller than
/// `in_channels` is ignored, and zero channel counts map nothing.
pub fn map_channels(
    input: &[f32],
    in_channels: usize,
    out_channels: usize,
    out: &mut Vec<f32>,
) -> usize {
    if in_channels == 0 || out_channels == 0 {
        return 0;
    }
    let frames = input.len() / in_channels;
    let before = out.len();
    for frame in 0..frames {
        let src = &input[frame * in_channels..(frame + 1) * in_channels];
        if out_channels == 1 {
            let sum: f32 = src.iter().sum();
            out.push(sum / in_channels as f32);
        } else if in_channels == 1 {
            for _ in 0..out_channels {
                out.push(src[0]);
            }
        } else {
            for channel in 0..out_channels {
                out.push(src.get(channel).copied().unwrap_or(0.0));
            }
        }
    }
    out.len() - before
}

#[test]
fn mono_input_duplicates_into_every_output_channel() {
    // Pre-existing content must be preserved; only new samples are counted.
    let mut out = vec![-1.0];
    let written = map_channels(&[0.25, -0.25], 1, 2, &mut out);
    assert_eq!(written, 4);
    assert_eq!(out, [-1.0, 0.25, 0.25, -0.25, -0.25]);
}

#[test]
fn mono_output_averages_all_input_channels() {
    let mut out = Vec::new();
    let written = map_channels(&[0.25, 0.75, -0.5, 0.5], 2, 1, &mut out);
    assert_eq!(written, 2);
    assert_eq!(out, [0.5, 0.0]);
}

#[test]
fn equal_channel_counts_copy_frames_unchanged() {
    let input = [0.25, -0.25, 0.5, 0.75];
    let mut out = Vec::new();
    let written = map_channels(&input, 2, 2, &mut out);
    assert_eq!(written, 4);
    assert_eq!(out, input);
}

#[test]
fn widening_silences_the_extra_output_channels() {
    let mut out = Vec::new();
    let written = map_channels(&[0.25, -0.25, 0.5, -0.5], 2, 6, &mut out);
    assert_eq!(written, 12);
    assert_eq!(
        out,
        [
            0.25, -0.25, 0.0, 0.0, 0.0, 0.0, 0.5, -0.5, 0.0, 0.0, 0.0, 0.0
        ]
    );
}

#[test]
fn narrowing_keeps_only_the_leading_input_channels() {
    let mut out = Vec::new();
    let written = map_channels(&[0.25, -0.25, 0.5, 0.75, -0.5, 0.0], 6, 2, &mut out);
    assert_eq!(written, 2);
    assert_eq!(out, [0.25, -0.25]);
}

#[test]
fn partial_trailing_frames_and_zero_channel_counts_write_nothing() {
    let mut out = Vec::new();
    assert_eq!(map_channels(&[0.25, 0.5, 0.75], 2, 2, &mut out), 2);
    assert_eq!(out, [0.25, 0.5]); // third sample is a torn frame: ignored
    assert_eq!(map_channels(&[0.25, 0.5], 0, 2, &mut out), 0);
    assert_eq!(map_channels(&[0.25, 0.5], 2, 0, &mut out), 0);
    assert_eq!(out.len(), 2);
}
