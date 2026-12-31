use super::*;

#[test]
fn delay_rejects_unrepresentable_or_excessive_storage_before_allocation() {
    let settings = DelaySettings::default();
    for (channels, sample_rate) in [
        (1, f64::MAX),
        (usize::MAX, 48_000.0),
        (257, 48_000.0),
        (256, 1_000_000.0),
    ] {
        assert!(matches!(
            Delay::new(channels, settings, sample_rate),
            Err(ProcessorError::InvalidIo)
        ));
    }
}

#[test]
fn delay_preserves_state_across_blocks() {
    let mut arena = arena::<f64>(&[1, 1]);
    seed(&mut arena, 0, &[&[1.0, 2.0, 3.0, 4.0]]);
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
    let settings = DelaySettings {
        delay_ms: 1.0,
        max_delay_ms: 10.0,
        mix: 1.0,
        ..DelaySettings::default()
    };
    let (_, parameters) =
        parameter_channel(Delay::parameters(PROCESSOR, settings).to_vec(), 1, 1, 1, 16).unwrap();
    let bindings = parameters.bindings(PROCESSOR);
    let mut delay = Delay::new(1, settings, 1_000.0).unwrap();
    for (start, frames) in [(0, 2), (2, 2)] {
        arena
            .with_io(&io, start..start + frames, |io| {
                delay.process(
                    &ProcessContext {
                        timeline_start: start as u64,
                        frames,
                        processing_sr: 1_000.0,
                        ..CONTEXT
                    },
                    io,
                    parameters.view(&bindings),
                    crate::signal::ProcessSignals::empty(&mut ()),
                )
            })
            .unwrap();
    }
    assert_samples_exact(&mut arena, 1, &[&[0.0, 1.0, 2.0, 3.0]]);
}

#[test]
fn delay_clamps_delay_frames_instead_of_modulo_wrapping() {
    let mut arena = BufferArena::<f64>::new(
        &[BufferSlotLayout {
            channels: 1,
            capacity_frames: 5,
        }; 2],
        4096,
    )
    .unwrap();
    // Impulse at frame 0; max delay is 2 ms @ 1 kHz (2 frames), capacity = 3.
    let input = [1.0, 0.0, 0.0, 0.0, 0.0];
    let write = arena
        .prepare_io(&[PortAccess::Write {
            port: 0,
            slot: arena.slot(0).unwrap(),
        }])
        .unwrap();
    arena
        .with_io(&write, 0..5, |io| {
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
    // delay_ms = 3.0 would wrap modulo 3 to delay 0 if unwrapped.
    let settings = DelaySettings {
        delay_ms: 3.0,
        max_delay_ms: 2.0,
        mix: 1.0,
        ..DelaySettings::default()
    };
    let mut specs = Delay::parameters(PROCESSOR, settings);
    specs[0].domain = ParamDomain::Float {
        min: 0.0,
        max: 10.0,
    };
    let (_, parameters) = parameter_channel(specs.to_vec(), 1, 1, 1, 16).unwrap();
    let bindings = parameters.bindings(PROCESSOR);
    let mut delay = Delay::new(1, settings, 1_000.0).unwrap();
    arena
        .with_io(&io, 0..5, |io| {
            delay.process(
                &ProcessContext {
                    timeline_start: 0,
                    frames: 5,
                    processing_sr: 1_000.0,
                    ..CONTEXT
                },
                io,
                parameters.view(&bindings),
                crate::signal::ProcessSignals::empty(&mut ()),
            )
        })
        .unwrap();
    // Clamped to max delay (2 frames): impulse lands at frame 2, not frame 0.
    let read = arena
        .prepare_io(&[PortAccess::Read {
            port: 0,
            slot: arena.slot(1).unwrap(),
        }])
        .unwrap();
    arena
        .with_io(&read, 0..5, |io| {
            let ProcessIo::ReadOnly { inputs } = io else {
                panic!()
            };
            assert_eq!(
                inputs.get(0).unwrap().channel(0),
                &[0.0, 0.0, 1.0, 0.0, 0.0]
            );
        })
        .unwrap();
}

#[test]
fn delay_validates_float_domains_and_recovers_from_non_finite_input() {
    let settings = DelaySettings {
        delay_ms: 1.0,
        max_delay_ms: 10.0,
        feedback: 0.5,
        mix: 1.0,
    };
    let delay = Delay::new(1, settings, 1_000.0).unwrap();
    for (index, bad_domain) in [
        (
            0,
            ParamDomain::Float {
                min: -1.0,
                max: 10.0,
            },
        ),
        (
            1,
            ParamDomain::Float {
                min: -1.5,
                max: 0.5,
            },
        ),
        (2, ParamDomain::Float { min: 0.0, max: 2.0 }),
    ] {
        let mut specs = Delay::parameters(PROCESSOR, settings);
        specs[index].domain = bad_domain;
        let (_, params) = parameter_channel(specs.to_vec(), 1, 1, 1, 16).unwrap();
        let bindings = params.bindings(PROCESSOR);
        assert_eq!(
            RtProcessor::<f64>::validate_parameters(&delay, params.view(&bindings)),
            Err(ProcessorError::InvalidParameterDomain)
        );
    }

    let mut arena = BufferArena::<f64>::new(
        &[BufferSlotLayout {
            channels: 1,
            capacity_frames: 5,
        }; 2],
        4096,
    )
    .unwrap();
    let input = [f64::NAN, f64::INFINITY, 1.0, 0.0, 0.0];
    let write = arena
        .prepare_io(&[PortAccess::Write {
            port: 0,
            slot: arena.slot(0).unwrap(),
        }])
        .unwrap();
    arena
        .with_io(&write, 0..5, |io| {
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
        parameter_channel(Delay::parameters(PROCESSOR, settings).to_vec(), 1, 1, 1, 16).unwrap();
    let bindings = parameters.bindings(PROCESSOR);
    let mut delay = Delay::new(1, settings, 1_000.0).unwrap();
    arena
        .with_io(&io, 0..5, |io| {
            delay.process(
                &ProcessContext {
                    timeline_start: 0,
                    frames: 5,
                    processing_sr: f64::NAN,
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
        .with_io(&read, 0..5, |io| {
            let ProcessIo::ReadOnly { inputs } = io else {
                panic!()
            };
            for &sample in inputs.get(0).unwrap().channel(0) {
                assert!(sample.is_finite(), "non-finite delay output: {sample}");
            }
        })
        .unwrap();
}
