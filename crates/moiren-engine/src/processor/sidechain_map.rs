//! Shared channel adaptation for sidechain feeds (design 27, R-6). Detector
//! conditioning and the plugin bus bridge need a fixed width while any
//! non-zero upstream width may arrive; this module is the one implementation
//! of that mapping so the rules cannot drift between callers.

use crate::sample::ProcessingSample;

/// Channel adaptation of one frame, the single implementation shared by the
/// builtin dynamics detectors and the plugin bus bridge (design 27, R-6).
/// `source` holds one sample per upstream channel at this frame;
/// `target` receives one sample per destination channel.
///
/// Equal widths map 1:1; a mono feed fans out to every destination; a
/// multichannel feed down to mono takes the equal-weight mean; any other
/// multichannel shape copies the first `min(src, dst)` channels in order,
/// zero-pads the shortfall and drops the surplus without energy folding.
/// Mean arithmetic runs in f64 (via `to_f64`/`from_f64`) so f32 and f64
/// graphs share one rounding story; every other path passes the original
/// values through untouched.
///
/// An empty `source` is caller misuse (an unconnected feed): the kernel
/// writes zeros instead of reading out of bounds. Pure, stateless and
/// allocation-free, so it is safe on the audio thread.
pub(crate) fn adapt_frame<S: ProcessingSample>(source: &[S], target: &mut [S]) {
    let src = source.len();
    let dst = target.len();
    if src == dst {
        target.copy_from_slice(source);
    } else if src == 0 {
        target.fill(S::ZERO);
    } else if src == 1 {
        target.fill(source[0]);
    } else if dst == 1 {
        // src >= 2 here; f64 arithmetic keeps f32 and f64 graphs identical.
        let sum: f64 = source.iter().map(|&sample| sample.to_f64()).sum();
        target[0] = S::from_f64(sum / src as f64);
    } else {
        let shared = src.min(dst);
        for (target, source) in target[..shared].iter_mut().zip(source) {
            *target = *source;
        }
        target[shared..].fill(S::ZERO);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bit-level view of one sample. It never goes through a float
    /// operation: Miri randomizes the sign and payload of every NaN that
    /// leaves one (including the `f32 as f64` widening), so a comparison
    /// that widens first can see two different NaNs where the kernel
    /// copied one.
    trait SampleBits: ProcessingSample {
        fn bits(self) -> u64;
    }

    impl SampleBits for f32 {
        fn bits(self) -> u64 {
            u64::from(self.to_bits())
        }
    }

    impl SampleBits for f64 {
        fn bits(self) -> u64 {
            self.to_bits()
        }
    }

    /// Bit-exact comparison: `assert_eq` would equate +0.0 with -0.0 and any
    /// NaN with any NaN, so pass-through claims go through the bits.
    fn assert_bits<S: SampleBits>(target: &[S], expected: &[S]) {
        assert_eq!(target.len(), expected.len());
        for (target, expected) in target.iter().zip(expected) {
            assert_eq!(target.bits(), expected.bits());
        }
    }

    #[test]
    fn equal_width_copies_each_channel_by_value() {
        // Rule 1, f64: the sentinel proves every destination slot is
        // rewritten from its upstream channel.
        let mut target = [7.5f64, 7.5, 7.5];
        adapt_frame(&[0.25, -1.5, 3.0], &mut target);
        assert_eq!(target, [0.25, -1.5, 3.0]);
        // Rule 1, f32.
        let mut target = [-9.0f32, -9.0];
        adapt_frame(&[100.5, -0.25], &mut target);
        assert_eq!(target, [100.5, -0.25]);
    }

    #[test]
    fn mono_feed_fans_out_to_every_destination() {
        // Rule 2, f64: the single upstream sample replaces the sentinel in
        // every destination channel.
        let mut target = [7.5f64; 4];
        adapt_frame(&[-0.75], &mut target);
        assert_eq!(target, [-0.75; 4]);
        // Rule 2, f32.
        let mut target = [0.0f32; 2];
        adapt_frame(&[1.25], &mut target);
        assert_eq!(target, [1.25; 2]);
    }

    #[test]
    fn downmix_takes_the_equal_weight_mean() {
        // Rule 3, f64: (1 + 2 + 4) / 3 does not terminate; the result is the
        // correctly rounded f64 quotient.
        let mut target = [0.0f64];
        adapt_frame(&[1.0, 2.0, 4.0], &mut target);
        assert_eq!(target[0], 2.333_333_333_333_333_5);
        // Rounding case: the f64 sum of these literals is 0.6000000000000001
        // and its quotient rounds to ...004, not to the plain 0.2 literal.
        let mut target = [0.0f64];
        adapt_frame(&[0.1, 0.2, 0.3], &mut target);
        assert_eq!(target[0], 0.200_000_000_000_000_04);
        // Rule 3, f32: the result must be the f64 mean narrowed to f32
        // (7/3 does not terminate in either precision).
        let mut target = [0.0f32];
        adapt_frame(&[1.0f32, 2.0, 4.0], &mut target);
        assert_eq!(target[0], (7.0f64 / 3.0) as f32);
        // Narrowing also lands on plain 0.2 here: the exact f64 mean
        // 0.20000000546... sits below the halfway point between the f32
        // neighbors of 0.2.
        let mut target = [0.0f32];
        adapt_frame(&[0.1f32, 0.2, 0.3], &mut target);
        assert_eq!(target[0], 0.2f32);
    }

    #[test]
    fn extra_destinations_are_zero_padded_without_energy_folding() {
        // Rule 4, f64: wider destination copies in order, zero-pads the tail.
        let mut target = [7.5f64; 3];
        adapt_frame(&[0.5, -0.25], &mut target);
        assert_eq!(target, [0.5, -0.25, 0.0]);
    }

    #[test]
    fn surplus_source_channels_are_dropped_in_order() {
        // Rule 4, f32: narrower destination keeps the leading channels only.
        let mut target = [-9.0f32, -9.0];
        adapt_frame(&[1.5, 2.5, -3.5], &mut target);
        assert_eq!(target, [1.5, 2.5]);
    }

    #[test]
    fn empty_target_is_a_no_op() {
        adapt_frame(&[1.0, 2.0], &mut []);
        adapt_frame::<f64>(&[], &mut []);
        adapt_frame(&[1.0f32], &mut []);
    }

    #[test]
    fn unconnected_source_writes_zeros_instead_of_reading_oob() {
        // Caller misuse by contract; the kernel stays total. In particular
        // the mean branch must not divide an empty sum by zero into NaN.
        let mut target = [7.5f64; 3];
        adapt_frame(&[], &mut target);
        assert_eq!(target, [0.0; 3]);
        let mut target = [7.5f32; 1];
        adapt_frame(&[], &mut target);
        assert_eq!(target, [0.0]);
    }

    #[test]
    fn one_to_one_passes_special_values_through_bit_exact() {
        // No arithmetic on the 1:1 path: signed zeros keep their sign and
        // NaNs survive untouched, so the claim is checked at the bit level.
        let source = [-0.5, 0.0, -0.0, f64::INFINITY, f64::NEG_INFINITY, f64::NAN];
        let mut target = [0.0f64; 6];
        adapt_frame(&source, &mut target);
        assert_bits(&target, &source);
        let source = [
            0.0f32,
            -0.0,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NAN,
            -1.0,
        ];
        let mut target = [1.0f32; 6];
        adapt_frame(&source, &mut target);
        assert_bits(&target, &source);
    }
}
