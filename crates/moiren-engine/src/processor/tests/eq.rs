use super::*;

fn render<S: ProcessingSample>(
    chunks: &[usize],
    in_place: bool,
    settings: &EqSettings,
) -> Vec<f64> {
    let frames = chunks.iter().sum::<usize>();
    let mut arena = BufferArena::<S>::new(
        &[BufferSlotLayout {
            channels: 1,
            capacity_frames: frames,
        }; 2],
        frames * 2 * std::mem::size_of::<S>(),
    )
    .unwrap();
    let input = arena.slot(0).unwrap();
    let output = arena.slot(usize::from(!in_place)).unwrap();
    let write = arena
        .prepare_io(&[PortAccess::Write {
            port: 0,
            slot: input,
        }])
        .unwrap();
    arena
        .with_io(&write, 0..frames, |io| {
            let ProcessIo::Separate { mut outputs, .. } = io else {
                panic!()
            };
            for (index, sample) in outputs
                .get_mut(0)
                .unwrap()
                .channel_mut(0)
                .iter_mut()
                .enumerate()
            {
                *sample = S::from_f64(f64::from(index == 0));
            }
        })
        .unwrap();
    let accesses = if in_place {
        vec![PortAccess::InPlace {
            input: 0,
            output: 0,
            slot: input,
        }]
    } else {
        vec![
            PortAccess::Read {
                port: 0,
                slot: input,
            },
            PortAccess::Write {
                port: 0,
                slot: output,
            },
        ]
    };
    let io = arena.prepare_io(&accesses).unwrap();
    let (mut eq, specs) = Eq::prepare(1, PROCESSOR, settings).unwrap();
    let (_, parameters) = parameter_channel(specs, 1, 1, 1, frames as u64 + 1).unwrap();
    let bindings = parameters.bindings(PROCESSOR);
    let params = parameters.view(&bindings);

    RtProcessor::<S>::validate_io(&eq, &io).unwrap();
    RtProcessor::<S>::validate_parameters(&eq, params).unwrap();
    let mut start = 0;
    for &count in chunks {
        arena
            .with_io(&io, start..start + count, |io| {
                eq.process(
                    &ProcessContext {
                        timeline_start: start as u64,
                        frames: count,
                        ..CONTEXT
                    },
                    io,
                    params,
                    crate::signal::ProcessSignals::empty(&mut ()),
                )
            })
            .unwrap();
        start += count;
    }
    let read = arena
        .prepare_io(&[PortAccess::Read {
            port: 0,
            slot: output,
        }])
        .unwrap();
    arena
        .with_io(&read, 0..frames, |io| {
            let ProcessIo::ReadOnly { inputs } = io else {
                panic!()
            };
            inputs
                .get(0)
                .unwrap()
                .channel(0)
                .iter()
                .map(|sample| sample.to_f64())
                .collect()
        })
        .unwrap()
}

#[test]
fn eq_impulse_response_preserves_state_across_variable_blocks_in_both_precisions() {
    fn check<S: ProcessingSample>() {
        let settings = EqSettings {
            bands: vec![EqBand {
                gain_db: 12.0,
                ..EqBand::default()
            }],
        };
        for in_place in [false, true] {
            let whole = render::<S>(&[8], in_place, &settings);
            let split = render::<S>(&[1, 3, 2, 2], in_place, &settings);
            for (left, right) in whole.iter().zip(&split) {
                assert!((left - right).abs() < 2e-6, "{left} != {right}");
            }
            let amplitude = 10.0_f64.powf(12.0 / 40.0);
            let alpha = (2.0 * std::f64::consts::PI * 1_000.0 / 48_000.0).sin() / 2.0;
            let expected_first = (1.0 + alpha * amplitude) / (1.0 + alpha / amplitude);
            assert!((whole[0] - expected_first).abs() < 2e-6);
            assert!(whole[1].abs() > 0.01);
        }
    }
    check::<f32>();
    check::<f64>();
}

#[test]
fn eq_deserializes_explicit_empty_band_list() {
    use serde::{
        Deserialize,
        de::value::{Error, MapDeserializer, SeqDeserializer},
    };

    let empty = SeqDeserializer::<_, Error>::new(std::iter::empty::<f64>());
    let map = MapDeserializer::new([("bands", empty)].into_iter());
    assert!(EqSettings::deserialize(map).unwrap().bands.is_empty());
}

#[test]
fn eq_parameter_ids_stay_stable_when_bands_reorder() {
    let settings = EqSettings {
        bands: vec![
            EqBand {
                id: 18,
                ..Default::default()
            },
            EqBand::default(),
        ],
    };
    let ids = Eq::parameters(PROCESSOR, &settings)
        .into_iter()
        .map(|spec| spec.key.parameter.0)
        .collect::<Vec<_>>();
    assert_eq!(ids, [54, 55, 56, 0, 1, 2]);
}

#[test]
fn eq_rejects_invalid_bands_before_preparing_a_kernel() {
    let default = EqBand::default();
    let invalid = [
        vec![default; 2],
        vec![default; Eq::MAX_BANDS + 1],
        vec![EqBand {
            id: Eq::MAX_BANDS as u8,
            ..default
        }],
        vec![EqBand {
            frequency_hz: f64::NAN,
            ..default
        }],
        vec![EqBand {
            frequency_hz: 19.0,
            ..default
        }],
        vec![EqBand {
            gain_db: f64::INFINITY,
            ..default
        }],
        vec![EqBand {
            gain_db: -25.0,
            ..default
        }],
        vec![EqBand {
            q: 0.0,
            enabled: false,
            ..default
        }],
    ];
    for bands in invalid {
        let settings = EqSettings { bands };
        assert!(matches!(
            Eq::prepare(1, PROCESSOR, &settings),
            Err(ProcessorError::InvalidParameterDomain)
        ));
    }
    let settings = EqSettings {
        bands: (0..Eq::MAX_BANDS as u8)
            .map(|id| EqBand { id, ..default })
            .collect(),
    };
    assert_eq!(
        Eq::prepare(1, PROCESSOR, &settings).unwrap().1.len(),
        3 * Eq::MAX_BANDS
    );
}

#[test]
fn eq_rendered_response_matches_the_shared_magnitude_for_all_shapes() {
    let sample_rate = CONTEXT.processing_sr;
    let shapes = [
        EqShape::Bell,
        EqShape::LowShelf,
        EqShape::HighShelf,
        EqShape::LowCut,
        EqShape::HighCut,
        EqShape::Notch,
        EqShape::BandPass,
        EqShape::TiltShelf,
    ];
    for shape in shapes {
        let settings = EqSettings {
            bands: vec![
                EqBand {
                    shape,
                    slope: EqSlope::Db48,
                    gain_db: 9.0,
                    ..EqBand::default()
                },
                EqBand {
                    id: 7,
                    frequency_hz: 500.0,
                    gain_db: -4.0,
                    ..EqBand::default()
                },
                EqBand {
                    id: 4,
                    gain_db: 24.0,
                    enabled: false,
                    ..EqBand::default()
                },
            ],
        };
        let whole = render::<f64>(&[4096], false, &settings);
        let split = render::<f64>(&[13, 100, 3983], true, &settings);
        assert_eq!(whole.len(), split.len());
        // Miri may round independently prepared transcendental coefficients differently.
        for (frame, (&a, &b)) in whole.iter().zip(&split).enumerate() {
            assert!(
                (a - b).abs() < 1e-12,
                "{shape:?}, frame {frame}: {a} != {b}"
            );
        }
        for frequency in [400.0, 1_300.0, 5_000.0] {
            let omega = std::f64::consts::TAU * frequency / sample_rate;
            let (real, imaginary) =
                whole
                    .iter()
                    .enumerate()
                    .fold((0.0, 0.0), |(real, imaginary), (frame, sample)| {
                        let (sin, cos) = (omega * frame as f64).sin_cos();
                        (real + sample * cos, imaginary + sample * sin)
                    });
            let rendered = 20.0 * real.hypot(imaginary).log10();
            let response = settings.magnitude_db(sample_rate, frequency);
            assert!(
                (response - rendered).abs() < 1e-4,
                "{shape:?} at {frequency}: {response} != {rendered}"
            );
        }
    }
}

#[test]
fn eq_cut_slopes_have_nominal_cutoff_and_increasing_attenuation() {
    for (shape, stopband) in [(EqShape::LowCut, 250.0), (EqShape::HighCut, 4_000.0)] {
        let mut previous = 0.0;
        for slope in [
            EqSlope::Db6,
            EqSlope::Db12,
            EqSlope::Db24,
            EqSlope::Db36,
            EqSlope::Db48,
        ] {
            let band = EqBand {
                shape,
                slope,
                ..EqBand::default()
            };
            assert!((band.magnitude_db(48_000.0, band.frequency_hz) + 3.0103).abs() < 1e-5);
            let stop_db = band.magnitude_db(48_000.0, stopband);
            assert!(stop_db < previous - 10.0, "{shape:?} {slope:?}: {stop_db}");
            previous = stop_db;
        }
    }
}

#[test]
fn eq_empty_disabled_and_neutral_bands_preserve_the_signal() {
    for settings in [
        EqSettings { bands: vec![] },
        EqSettings {
            bands: vec![EqBand {
                enabled: false,
                shape: EqShape::LowCut,
                ..EqBand::default()
            }],
        },
        EqSettings::default(),
    ] {
        assert_eq!(render::<f32>(&[4], true, &settings), [1.0, 0.0, 0.0, 0.0]);
        assert!(settings.magnitude_db(48_000.0, 500.0).abs() < 1e-12);
    }
}

#[test]
fn eq_recovers_from_non_finite_input_and_flushes_denormals() {
    let settings = EqSettings {
        bands: vec![
            EqBand {
                id: 0,
                shape: EqShape::Bell,
                frequency_hz: 1_000.0,
                gain_db: 6.0,
                q: 2.0,
                ..EqBand::default()
            },
            EqBand {
                id: 1,
                shape: EqShape::LowCut,
                slope: EqSlope::Db6,
                frequency_hz: 200.0,
                ..EqBand::default()
            },
        ],
    };
    let mut arena = BufferArena::<f64>::new(
        &[BufferSlotLayout {
            channels: 1,
            capacity_frames: 128,
        }; 2],
        8192,
    )
    .unwrap();
    let mut input = vec![0.0; 128];
    input[0] = f64::NAN;
    input[1] = f64::INFINITY;
    input[2] = 0.5;
    input[10] = 1e-35;
    let write = arena
        .prepare_io(&[PortAccess::Write {
            port: 0,
            slot: arena.slot(0).unwrap(),
        }])
        .unwrap();
    arena
        .with_io(&write, 0..128, |io| {
            let ProcessIo::Separate { mut outputs, .. } = io else {
                panic!()
            };
            outputs
                .get_mut(0)
                .unwrap()
                .channel_mut(0)
                .copy_from_slice(&input);
        })
        .unwrap();
    let io = arena
        .prepare_io(&[
            PortAccess::Read {
                port: 0,
                slot: arena.slot(0).unwrap(),
            },
            PortAccess::Write {
                port: 0,
                slot: arena.slot(1).unwrap(),
            },
        ])
        .unwrap();
    let (_, parameters) =
        parameter_channel(Eq::parameters(PROCESSOR, &settings), 1, 1, 1, 16).unwrap();
    let bindings = parameters.bindings(PROCESSOR);
    let mut eq = Eq::for_layout(1, &settings);
    arena
        .with_io(&io, 0..128, |io| {
            eq.process(
                &ProcessContext {
                    timeline_start: 0,
                    frames: 128,
                    processing_sr: 48_000.0,
                    ..CONTEXT
                },
                io,
                parameters.view(&bindings),
                crate::signal::ProcessSignals::empty(&mut ()),
            )
        })
        .unwrap();
    let read = arena
        .prepare_io(&[PortAccess::Read {
            port: 0,
            slot: arena.slot(1).unwrap(),
        }])
        .unwrap();
    arena
        .with_io(&read, 0..128, |io| {
            let ProcessIo::ReadOnly { inputs } = io else {
                panic!()
            };
            let block = inputs.get(0).unwrap();
            let ch = block.channel(0);
            assert!(ch.iter().all(|s| s.is_finite()), "EQ latched non-finite");
            assert!(ch[2].abs() > 0.0, "EQ must recover for finite input");
        })
        .unwrap();
}
