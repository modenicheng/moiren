//! Tests for the shared sidechain detector conditioner
//! (`builtin::sidechain`, design 27 S3a-3). f64 only: the conditioner is the
//! f64 detection front end the dynamics kernels drive per frame.

use crate::processor::builtin::sidechain::{
    EffectiveSource, SidechainConditioner, SidechainFrame, SidechainSettings, SidechainSource,
    linked_amplitude, linked_level_db,
};

/// A minimal tagged-value map deserializer so the serde attributes of
/// `SidechainSettings` (`default`, `deny_unknown_fields`, the snake_case
/// enum) can be exercised without a JSON dependency in this crate. Values
/// ride `MapDeserializer` (as in the `recorder`/`spectrum` settings tests);
/// mixed field types need this one enum adapter, unit-variant enums decode
/// from their name via `StrDeserializer`'s own `EnumAccess`. Visible to the
/// sibling test modules so the compressor settings serde tests reuse it.
pub(super) mod wire {
    use serde::de::value::{Error, MapDeserializer};
    use serde::de::{self, Deserialize, IntoDeserializer, Visitor};
    use serde::forward_to_deserialize_any;

    #[derive(Clone, Copy)]
    pub enum Value {
        Bool(bool),
        Num(f64),
        Str(&'static str),
    }

    // Module-public so the `IntoDeserializer` impl on the public `Value`
    // does not leak a more private type (private_interfaces).
    pub struct ValueDe(Value);

    impl<'de> IntoDeserializer<'de, Error> for Value {
        type Deserializer = ValueDe;
        fn into_deserializer(self) -> ValueDe {
            ValueDe(self)
        }
    }

    impl<'de> de::Deserializer<'de> for ValueDe {
        type Error = Error;
        fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
            match self.0 {
                Value::Bool(value) => visitor.visit_bool(value),
                Value::Num(value) => visitor.visit_f64(value),
                Value::Str(value) => visitor.visit_str(value),
            }
        }
        // Unit-variant enums decode from their name, external tagging style.
        fn deserialize_enum<V: Visitor<'de>>(
            self,
            _name: &'static str,
            _variants: &'static [&'static str],
            visitor: V,
        ) -> Result<V::Value, Error> {
            match self.0 {
                Value::Str(name) => visitor.visit_enum(name.into_deserializer()),
                _ => Err(de::Error::custom("expected an enum variant name")),
            }
        }
        forward_to_deserialize_any! {
            bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
            bytes byte_buf option unit unit_struct newtype_struct seq tuple
            tuple_struct map struct identifier ignored_any
        }
    }

    /// Deserializes `T` from a field map; exhausted keys end the map so
    /// `#[serde(default)]` fills the rest.
    pub fn from_fields<'de, T: Deserialize<'de>>(
        fields: &'de [(&'static str, Value)],
    ) -> Result<T, Error> {
        T::deserialize(MapDeserializer::<_, Error>::new(fields.iter().copied()))
    }
}

fn params() -> SidechainFrame {
    SidechainFrame {
        source: SidechainSource::Auto,
        audition: false,
        hpf_enabled: false,
        hpf_freq_hz: 80.0,
        lpf_enabled: false,
        lpf_freq_hz: 12_000.0,
    }
}

fn db_to_gain(db: f64) -> f64 {
    10.0_f64.powf(db / 20.0)
}

/// Bit-exact comparison: `assert_eq` would equate +0.0 with -0.0 and any NaN
/// with any NaN, so pass-through claims go through the bits (same contract as
/// the `sidechain_map` tests' helper).
fn assert_bits(target: &[f64], expected: &[f64]) {
    assert_eq!(target.len(), expected.len());
    for (index, (target, expected)) in target.iter().zip(expected).enumerate() {
        assert_eq!(
            target.to_bits(),
            expected.to_bits(),
            "sample {index}: {target} vs {expected}"
        );
    }
}

/// Peak of the last of three 1024-frame sine blocks through a mono
/// conditioner at 48 kHz; three blocks ride out the filter start-up
/// transient before the measurement.
fn sine_peak(params: SidechainFrame, sine_hz: f64) -> f64 {
    const SAMPLE_RATE: f64 = 48_000.0;
    const BLOCK_FRAMES: usize = 1024;
    const BLOCKS: usize = 3;
    let mut conditioner = SidechainConditioner::new(1, SAMPLE_RATE);
    let mut peak = 0.0_f64;
    for block in 0..BLOCKS {
        for n in 0..BLOCK_FRAMES {
            let t = ((block * BLOCK_FRAMES + n) as f64) / SAMPLE_RATE;
            let input = [(std::f64::consts::TAU * sine_hz * t).sin()];
            let frame = conditioner.frame(&input, None, params);
            if block + 1 == BLOCKS {
                peak = peak.max(frame.samples[0].abs());
            }
        }
    }
    peak
}

#[test]
fn passthrough_frames_borrow_the_caller_slice() {
    let mut conditioner = SidechainConditioner::new(2, 48_000.0);
    let main = [0.25, -1.5];
    // Internal pass-through: bit-exact and the same slice, no copy (R-ac).
    let frame = conditioner.frame(&main, None, params());
    assert_eq!(frame.source, EffectiveSource::Internal);
    assert!(std::ptr::eq(frame.samples.as_ptr(), main.as_ptr()));
    assert_bits(frame.samples, &main);
    // Equal-width external pass-through borrows the sidechain slice.
    let side = [-0.75, 2.0];
    let frame = conditioner.frame(&main, Some(&side), params());
    assert_eq!(frame.source, EffectiveSource::External);
    assert!(std::ptr::eq(frame.samples.as_ptr(), side.as_ptr()));
    assert_bits(frame.samples, &side);
    // Signed zeros and NaNs ride the pass-through verbatim: the R-ac path is
    // identity, not arithmetic, so their bit patterns survive untouched.
    let exceptional = [-0.0, f64::NAN];
    let frame = conditioner.frame(&exceptional, None, params());
    assert!(std::ptr::eq(frame.samples.as_ptr(), exceptional.as_ptr()));
    assert_bits(frame.samples, &exceptional);
    // The buffered paths must hand out a different slice: filtering copies
    // into the conditioner's own buffer.
    let filtered = SidechainFrame {
        hpf_enabled: true,
        ..params()
    };
    let frame = conditioner.frame(&main, None, filtered);
    assert!(!std::ptr::eq(frame.samples.as_ptr(), main.as_ptr()));
    assert_eq!(frame.samples.len(), 2);
}

#[test]
fn hpf_at_1khz_blocks_50hz_and_passes_5khz() {
    let params = SidechainFrame {
        hpf_enabled: true,
        hpf_freq_hz: 1_000.0,
        ..params()
    };
    let low_db = 20.0 * sine_peak(params, 50.0).log10();
    assert!(low_db <= -20.0, "50 Hz through a 1 kHz HPF: {low_db} dB");
    let high_db = 20.0 * sine_peak(params, 5_000.0).log10();
    assert!(
        high_db.abs() < 1.0,
        "5 kHz through a 1 kHz HPF: {high_db} dB"
    );
}

#[test]
fn lpf_at_1khz_passes_50hz_and_blocks_5khz() {
    let params = SidechainFrame {
        lpf_enabled: true,
        lpf_freq_hz: 1_000.0,
        ..params()
    };
    let low_db = 20.0 * sine_peak(params, 50.0).log10();
    assert!(low_db.abs() < 1.0, "50 Hz through a 1 kHz LPF: {low_db} dB");
    let high_db = 20.0 * sine_peak(params, 5_000.0).log10();
    assert!(high_db <= -20.0, "5 kHz through a 1 kHz LPF: {high_db} dB");
}

#[test]
fn linked_level_db_takes_exact_fast_paths_at_the_endpoints() {
    // R-o: the blend would be `1·(−inf) + 0·(−inf)` = NaN, the fast path is −inf.
    assert_eq!(
        linked_level_db(f64::NEG_INFINITY, f64::NEG_INFINITY, 1.0),
        f64::NEG_INFINITY
    );
    assert_eq!(
        linked_level_db(f64::NEG_INFINITY, f64::NEG_INFINITY, 0.0),
        f64::NEG_INFINITY
    );
    assert_eq!(
        linked_level_db(f64::NEG_INFINITY, f64::NEG_INFINITY, 0.5),
        f64::NEG_INFINITY
    );
    // An infinite loudest-channel level dominates any partial link the same
    // way: `link·(±inf) + (1−link)·(∓inf)` would be NaN, the total result is
    // that infinity.
    assert_eq!(
        linked_level_db(f64::NEG_INFINITY, f64::INFINITY, 0.5),
        f64::INFINITY
    );
    assert_eq!(
        linked_level_db(f64::NEG_INFINITY, f64::INFINITY, 0.25),
        f64::INFINITY
    );
    assert_eq!(
        linked_level_db(f64::INFINITY, f64::NEG_INFINITY, 0.5),
        f64::NEG_INFINITY
    );
    assert_eq!(linked_level_db(3.0, 7.0, 1.0), 7.0);
    assert_eq!(linked_level_db(3.0, 7.0, 0.0), 3.0);
    // Midpoints interpolate monotonically between the per-channel level and
    // the loudest channel.
    let mut previous = 3.0;
    for link in [0.25, 0.5, 0.75] {
        let value = linked_level_db(3.0, 7.0, link);
        assert!(value > previous, "link {link}: {value} after {previous}");
        assert!(value < 7.0);
        previous = value;
    }
}

#[test]
fn linked_amplitude_matches_the_db_formula_without_nan() {
    assert_eq!(linked_amplitude(0.0, 0.0, 0.5), 0.0);
    assert_eq!(linked_amplitude(0.0, 2.0, 0.5), 0.0);
    assert_eq!(linked_amplitude(0.5, 2.0, 1.0), 2.0);
    assert_eq!(linked_amplitude(0.5, 2.0, 0.0), 0.5);
    // Geometric midpoint: sqrt(0.5)·sqrt(2) within 1e-12 of 1.0.
    let half = linked_amplitude(0.5, 2.0, 0.5);
    assert!((half - 1.0).abs() < 1e-12, "sqrt(0.5)·sqrt(2): {half}");
    // Out-of-domain links take the nearest endpoint; NaN link behaves
    // unlinked rather than poisoning the detector.
    assert_eq!(linked_amplitude(0.5, 2.0, -1.0), 0.5);
    assert_eq!(linked_amplitude(0.5, 2.0, 2.0), 2.0);
    assert_eq!(linked_amplitude(0.5, 2.0, f64::NAN), 0.5);
    // Silence and infinities never manufacture NaN.
    for &link in &[0.0_f64, 0.25, 0.5, 0.75, 1.0] {
        for &peak in &[0.0, 0.001, 0.5, 4.0, f64::INFINITY] {
            for &peak_max in &[0.0, 0.25, 1.0, 9.0, f64::INFINITY] {
                let amplitude = linked_amplitude(peak, peak_max, link);
                assert!(
                    !amplitude.is_nan(),
                    "linked_amplitude({peak}, {peak_max}, {link}) is NaN"
                );
                // One deliberate divergence: a silent channel blended toward
                // an infinitely loud one folds to silence in the linear form
                // (a zero peak is caught before the powers) while the dB form
                // declares the infinite loudest channel dominant. Every other
                // combination must agree with the dB-domain formula.
                let silent_toward_infinite = peak == 0.0 && peak_max == f64::INFINITY;
                if !silent_toward_infinite {
                    let via_db = db_to_gain(linked_level_db(
                        20.0 * peak.log10(),
                        20.0 * peak_max.log10(),
                        link,
                    ));
                    assert!(
                        amplitude == via_db
                            || (amplitude - via_db).abs() <= 1e-12 * amplitude.abs().max(1.0),
                        "linked_amplitude({peak}, {peak_max}, {link}) = {amplitude} vs {via_db} via dB"
                    );
                }
            }
        }
    }
}

#[test]
fn source_selection_follows_the_request_and_the_feed() {
    let mut conditioner = SidechainConditioner::new(2, 48_000.0);
    let main = [0.5, -0.25];
    let side = [0.75, -0.5];
    // Auto tracks the connected feed.
    let frame = conditioner.frame(&main, Some(&side), params());
    assert_eq!(frame.source, EffectiveSource::External);
    let frame = conditioner.frame(&main, None, params());
    assert_eq!(frame.source, EffectiveSource::Internal);
    assert_bits(frame.samples, &main);
    // Forced internal ignores the connected feed.
    let forced = SidechainFrame {
        source: SidechainSource::Internal,
        ..params()
    };
    let frame = conditioner.frame(&main, Some(&side), forced);
    assert_eq!(frame.source, EffectiveSource::Internal);
    assert_bits(frame.samples, &main);
    // Forced external without a feed detects silence, filters disabled.
    let forced = SidechainFrame {
        source: SidechainSource::External,
        ..params()
    };
    let frame = conditioner.frame(&main, None, forced);
    assert_eq!(frame.source, EffectiveSource::ExternalSilent);
    assert!(frame.samples.iter().all(|&sample| sample == 0.0));
    // Same with filters enabled: silence is reported without running them.
    let forced = SidechainFrame {
        source: SidechainSource::External,
        hpf_enabled: true,
        lpf_enabled: true,
        ..params()
    };
    let frame = conditioner.frame(&main, None, forced);
    assert_eq!(frame.source, EffectiveSource::ExternalSilent);
    assert!(frame.samples.iter().all(|&sample| sample == 0.0));
}

#[test]
fn silent_frames_leave_the_filter_state_frozen() {
    // The ExternalSilent path must not push the filters. Conditioner A rings
    // an impulse, sits through `GAP_FRAMES` silent frames with both filters
    // enabled, then rings the impulse again; conditioner B rings the same two
    // impulses with nothing in between, and conditioner P is the broken
    // counterfactual whose gap frames run plain zeros through the filters.
    // A frozen state reproduces B's response; pushing zeros decays it (the
    // 1 kHz HPF pole at 48 kHz settles in ~11 samples), which at this gap
    // moves the second response by ~0.49 — measured, see the P assertion.
    // Natively the two conditioner instances build identical coefficients,
    // so the frozen state is pinned bit-exact. Only Miri needs a tolerance:
    // its libm `tan` answered one identical argument with three different
    // bit patterns within a single process (≈4 ulp wobble on the response),
    // and 1e-12 is still eleven orders of magnitude below the pushed-state
    // deviation.
    const GAP_FRAMES: usize = 64;
    let filtered = SidechainFrame {
        hpf_enabled: true,
        hpf_freq_hz: 1_000.0,
        lpf_enabled: true,
        lpf_freq_hz: 12_000.0,
        ..params()
    };
    let silent = SidechainFrame {
        source: SidechainSource::External,
        ..filtered
    };
    let impulse = [1.0];
    let mut ringed = SidechainConditioner::new(1, 48_000.0);
    let rung = ringed.frame(&impulse, None, filtered);
    assert!(rung.samples[0] != 0.0, "the first impulse must ring");
    for _ in 0..GAP_FRAMES {
        let frame = ringed.frame(&impulse, None, silent);
        assert_eq!(frame.source, EffectiveSource::ExternalSilent);
        assert!(
            frame
                .samples
                .iter()
                .all(|&sample| sample.to_bits() == 0.0_f64.to_bits()),
            "silent detection must be exactly +0.0"
        );
    }
    let second_a = ringed.frame(&impulse, None, filtered).samples[0];
    let mut direct = SidechainConditioner::new(1, 48_000.0);
    direct.frame(&impulse, None, filtered);
    let second_b = direct.frame(&impulse, None, filtered).samples[0];
    assert!(second_b != 0.0, "the reference response must be nonzero");
    let tolerance = if cfg!(miri) { 1e-12 } else { 0.0 };
    assert!(
        (second_a - second_b).abs() <= tolerance,
        "frozen state must reproduce the response: {second_a} vs {second_b}"
    );
    // The counterfactual proves this gap length discriminates: zero frames
    // that DO run the filters decay the ringing state and move the second
    // response far outside the tolerance.
    let pushed = SidechainFrame {
        source: SidechainSource::Internal,
        ..filtered
    };
    let mut decayed = SidechainConditioner::new(1, 48_000.0);
    let silence = [0.0];
    decayed.frame(&impulse, None, filtered);
    for _ in 0..GAP_FRAMES {
        decayed.frame(&silence, None, pushed);
    }
    let second_p = decayed.frame(&impulse, None, filtered).samples[0];
    assert!(
        (second_p - second_b).abs() >= 1e-8,
        "pushed silence must be detectably different: {second_p} vs {second_b}"
    );
}

#[test]
fn external_feeds_adapt_to_the_detection_width() {
    let mut stereo = SidechainConditioner::new(2, 48_000.0);
    // Mono feed fans out to every detection channel.
    let main = [0.0, 0.0];
    let feed = [0.75];
    let frame = stereo.frame(&main, Some(&feed), params());
    assert_eq!(frame.samples, &[0.75, 0.75]);
    // Wider feed down to one detection channel takes the equal-weight mean,
    // the same f64 arithmetic `sidechain_map::adapt_frame` freezes.
    let mut mono = SidechainConditioner::new(1, 48_000.0);
    let main = [0.0];
    let feed = [1.0, 2.0, 4.0];
    let frame = mono.frame(&main, Some(&feed), params());
    assert_eq!(frame.samples.len(), 1);
    assert_eq!(frame.samples[0], 2.333_333_333_333_333_5);
}

#[test]
fn audition_ramp_reaches_full_mix_after_about_five_ms() {
    let sample_rate = 48_000.0;
    let step = 1.0 / (0.005 * sample_rate);
    let mut conditioner = SidechainConditioner::new(1, sample_rate);
    let main = [0.5];
    let on = SidechainFrame {
        audition: true,
        ..params()
    };
    // Stationary off is exactly +0.0, never -0.0.
    let frame = conditioner.frame(&main, None, params());
    assert_eq!(frame.audition_mix.to_bits(), 0.0_f64.to_bits());
    // Ramp up: one linear step per frame, clamped, exact 1.0 around 5 ms.
    let mut up = Vec::new();
    for _ in 0..260 {
        let frame = conditioner.frame(&main, None, on);
        up.push(frame.audition_mix);
    }
    for (index, &mix) in up.iter().enumerate().take(239) {
        let expected = (index + 1) as f64 * step;
        assert!(
            (mix - expected).abs() < 1e-12,
            "frame {index}: {mix} vs {expected}"
        );
    }
    assert!(
        up.windows(2).all(|pair| pair[0] <= pair[1]),
        "monotonic rise"
    );
    assert!(up.iter().all(|&mix| mix <= 1.0), "no overshoot");
    let full = up
        .iter()
        .position(|&mix| mix == 1.0)
        .expect("ramp reaches 1.0");
    assert!(full == 239 || full == 240, "5 ms full mix at frame {full}");
    assert!(up[full..].iter().all(|&mix| mix == 1.0), "clamped at 1.0");
    // Ramp down is symmetric, landing on exactly +0.0 (bits, so -0.0 cannot
    // masquerade as the stationary-off value).
    let mut down = Vec::new();
    for _ in 0..260 {
        let frame = conditioner.frame(&main, None, params());
        down.push(frame.audition_mix);
    }
    assert!(
        down.windows(2).all(|pair| pair[0] >= pair[1]),
        "monotonic fall"
    );
    let off = down
        .iter()
        .position(|&mix| mix.to_bits() == 0.0_f64.to_bits())
        .expect("ramp returns to +0.0");
    assert!(off == 239 || off == 240, "5 ms release at frame {off}");
    assert!(
        down[off..]
            .iter()
            .all(|&mix| mix.to_bits() == 0.0_f64.to_bits()),
        "clamped at exactly +0.0"
    );
}

#[test]
fn coefficient_cache_refreshes_only_on_a_key_change_and_keeps_state() {
    let mut conditioner = SidechainConditioner::new(1, 48_000.0);
    assert_eq!(conditioner.channels(), 1);
    let hpf_on = SidechainFrame {
        hpf_enabled: true,
        hpf_freq_hz: 1_000.0,
        ..params()
    };
    // First use builds, the same key afterwards is a cache hit.
    assert!(conditioner.refresh_hpf_coefficients(1_000.0));
    assert!(!conditioner.refresh_hpf_coefficients(1_000.0));
    // An impulse leaves state behind: the silent frame still rings.
    let impulse = [1.0];
    let silence = [0.0];
    let frame = conditioner.frame(&impulse, None, hpf_on);
    assert!(frame.samples[0] != 0.0);
    let frame = conditioner.frame(&silence, None, hpf_on);
    assert!(frame.samples[0] != 0.0);
    // A rate change invalidates the key (rebuild) but not the filter state.
    conditioner.set_sample_rate(96_000.0);
    assert!(conditioner.refresh_hpf_coefficients(1_000.0));
    let frame = conditioner.frame(&silence, None, hpf_on);
    assert!(
        frame.samples[0] != 0.0,
        "filter state survives a rate change"
    );
    // The LPF cache is independent.
    assert!(conditioner.refresh_lpf_coefficients(12_000.0));
    assert!(!conditioner.refresh_lpf_coefficients(12_000.0));
}

#[test]
fn source_int_conversion_round_trips_and_falls_back_to_auto() {
    for (value, expected) in [
        (0_i64, SidechainSource::Auto),
        (1, SidechainSource::Internal),
        (2, SidechainSource::External),
        (3, SidechainSource::Auto),
        (-7, SidechainSource::Auto),
    ] {
        assert_eq!(SidechainSource::from_int(value), expected);
    }
    for source in [
        SidechainSource::Auto,
        SidechainSource::Internal,
        SidechainSource::External,
    ] {
        assert_eq!(SidechainSource::from_int(source.to_int()), source);
    }
}

#[test]
fn settings_validity_tracks_domains() {
    assert!(SidechainSettings::default().valid());
    assert!(
        !SidechainSettings {
            hpf_freq_hz: 19.9,
            ..Default::default()
        }
        .valid()
    );
    assert!(
        !SidechainSettings {
            lpf_freq_hz: 20_000.1,
            ..Default::default()
        }
        .valid()
    );
    assert!(
        !SidechainSettings {
            hpf_freq_hz: f64::NAN,
            ..Default::default()
        }
        .valid()
    );
    assert!(
        !SidechainSettings {
            stereo_link: f64::NAN,
            ..Default::default()
        }
        .valid()
    );
    assert!(
        !SidechainSettings {
            stereo_link: 1.5,
            ..Default::default()
        }
        .valid()
    );
    assert!(
        !SidechainSettings {
            stereo_link: -0.5,
            ..Default::default()
        }
        .valid()
    );
    // Domain edges stay valid.
    assert!(
        SidechainSettings {
            hpf_freq_hz: 20.0,
            lpf_freq_hz: 20_000.0,
            stereo_link: 0.0,
            ..Default::default()
        }
        .valid()
    );
}

#[test]
fn settings_deserialization_fills_defaults_and_rejects_unknown_fields() {
    use wire::Value;
    // Missing fields take the container defaults; the snake_case enum reads
    // its text form.
    let settings = wire::from_fields::<SidechainSettings>(&[
        ("audition", Value::Bool(true)),
        ("source", Value::Str("external")),
        ("stereo_link", Value::Num(0.25)),
    ])
    .unwrap();
    assert_eq!(
        settings,
        SidechainSettings {
            source: SidechainSource::External,
            audition: true,
            stereo_link: 0.25,
            ..SidechainSettings::default()
        }
    );
    // An empty map is pure defaults.
    assert_eq!(
        wire::from_fields::<SidechainSettings>(&[]).unwrap(),
        SidechainSettings::default()
    );
    // Unknown fields are rejected.
    let error = wire::from_fields::<SidechainSettings>(&[
        ("hpf_enabled", Value::Bool(true)),
        ("bogus", Value::Bool(false)),
    ])
    .unwrap_err();
    assert!(error.to_string().contains("unknown field"), "{error}");
}
