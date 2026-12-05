pub(super) fn duration_100ns(frames: Option<u32>) -> Option<i64> {
    match frames {
        None => Some(0),
        Some(0) => None,
        // Round up to the first whole tick that represents at least this many frames.
        Some(frames) => Some(
            (u64::from(frames) * 10_000_000).div_ceil(u64::from(crate::NATIVE_SAMPLE_RATE)) as i64,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_uses_native_sentinel_and_explicit_zero_is_invalid() {
        assert_eq!(duration_100ns(None), Some(0));
        assert_eq!(duration_100ns(Some(0)), None);
    }

    #[test]
    fn presets_use_rational_48khz_conversion_rounded_up() {
        for (frames, expected) in [
            (128, 26_667),
            (256, 53_334),
            (480, 100_000),
            (512, 106_667),
            (1024, 213_334),
            (2048, 426_667),
        ] {
            assert_eq!(duration_100ns(Some(frames)), Some(expected));
        }
    }
}
