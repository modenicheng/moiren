//! Limiter sidechain tests (design 27, S3a-6a/6b). The contract half pins the
//! schema, the settings backfill, the IO admission matrix and the serde
//! compatibility surface; the frame-loop half drives the limiter detector
//! through a wired feed (link blend, filters, source selection, audition,
//! link switching, published reading) while the golden regression proves the
//! default parameter path is unchanged.

use super::*;
use crate::{buffer::PreparedIo, control::ControlError};
use moiren_core::protocol::{ApplyAt, ParameterId, ParameterRequest, ReplyCode};

/// Separate IO: the main input/output at width `main`, then one `Read` port
/// per `(port, width)` entry. The explicit port numbers let the matrix also
/// express the shapes `BufferSlotLayout` cannot (a two-input layout whose
/// port 1 is unbound is the numbering-gap twin of a zero-width feed).
fn prepared_io(main: usize, feeds: &[(u16, usize)]) -> PreparedIo {
    let slot = |channels| BufferSlotLayout {
        channels,
        capacity_frames: 8,
    };
    let mut layouts = vec![slot(main), slot(main)];
    for &(_, width) in feeds {
        layouts.push(slot(width));
    }
    let arena = BufferArena::<f64>::new(&layouts, 4096).unwrap();
    let mut access = vec![
        PortAccess::Read {
            port: 0,
            slot: arena.slot(0).unwrap(),
        },
        PortAccess::Write {
            port: 0,
            slot: arena.slot(1).unwrap(),
        },
    ];
    for (index, &(port, _)) in feeds.iter().enumerate() {
        access.push(PortAccess::Read {
            port,
            slot: arena.slot(2 + index).unwrap(),
        });
    }
    arena.prepare_io(&access).unwrap()
}

/// The recorded-intent backfill with only `overrides` applied: every other
/// parameter keeps its settings fallback.
fn resolve_with(overrides: &[(ParameterId, ParamValue)]) -> LimiterSettings {
    Limiter::resolve_settings(LimiterSettings::default(), |id, fallback| {
        overrides
            .iter()
            .find(|(target, _)| *target == id)
            .map_or(fallback, |(_, value)| *value)
    })
}

/// Validates a schema table through the live parameter channel.
fn validate_schema(specs: Vec<ParamSpec>) -> Result<(), ProcessorError> {
    let (_, runtime) = parameter_channel(specs, 1, 1, 4, 16).unwrap();
    let bindings = runtime.bindings(PROCESSOR);
    RtProcessor::<f64>::validate_parameters(&Limiter::new(2), runtime.view(&bindings))
}

fn default_schema() -> Vec<ParamSpec> {
    Limiter::parameters(PROCESSOR, LimiterSettings::default()).to_vec()
}

fn schema_index(specs: &[ParamSpec], id: ParameterId) -> usize {
    specs
        .iter()
        .position(|spec| spec.key.parameter == id)
        .unwrap_or_else(|| panic!("schema is missing parameter {id:?}"))
}

#[test]
fn parameter_table_publishes_the_float_schema_plus_the_sidechain_ids() {
    let specs = default_schema();
    assert_eq!(specs.len(), 10);
    // The table stays indexable by parameter id: order is the contract (the
    // app reads params[0..2] by position, so the new ids must be appended).
    for (index, spec) in specs.iter().enumerate() {
        assert_eq!(spec.key.processor, PROCESSOR);
        assert_eq!(spec.key.parameter, ParameterId(index as u32));
    }
    assert_eq!(Limiter::SC_SOURCE, ParameterId(3));
    assert_eq!(Limiter::SC_AUDITION, ParameterId(4));
    assert_eq!(Limiter::SC_HPF_ENABLED, ParameterId(5));
    assert_eq!(Limiter::SC_HPF_FREQ, ParameterId(6));
    assert_eq!(Limiter::SC_LPF_ENABLED, ParameterId(7));
    assert_eq!(Limiter::SC_LPF_FREQ, ParameterId(8));
    assert_eq!(Limiter::SC_LINK, ParameterId(9));
    // IDs 0–2: the float domains and initials are unchanged.
    let floats = [
        (
            ParamDomain::Float {
                min: -60.0,
                max: 0.0,
            },
            -1.0,
        ), // threshold
        (
            ParamDomain::Float {
                min: 0.0,
                max: 5_000.0,
            },
            50.0,
        ), // release
        (
            ParamDomain::Float {
                min: -60.0,
                max: 60.0,
            },
            0.0,
        ), // input gain
    ];
    for (index, (domain, initial)) in floats.iter().enumerate() {
        assert_eq!(specs[index].domain, *domain, "domain of parameter {index}");
        assert_eq!(
            specs[index].initial,
            ParamValue::Float(*initial),
            "initial of parameter {index}"
        );
    }
    // IDs 3–9: the sidechain schema of the total spec, kind by kind, item by
    // item equal to the compressor's ids 10–16.
    let sidechain = [
        (ParamDomain::Int { min: 0, max: 2 }, ParamValue::Int(0)), // source: Auto
        (ParamDomain::Bool, ParamValue::Bool(false)),              // audition
        (ParamDomain::Bool, ParamValue::Bool(false)),              // HPF enabled
        (
            ParamDomain::Float {
                min: 20.0,
                max: 20_000.0,
            },
            ParamValue::Float(80.0),
        ),
        (ParamDomain::Bool, ParamValue::Bool(false)), // LPF enabled
        (
            ParamDomain::Float {
                min: 20.0,
                max: 20_000.0,
            },
            ParamValue::Float(12_000.0),
        ),
        (
            ParamDomain::Float { min: 0.0, max: 1.0 },
            ParamValue::Float(1.0),
        ), // link
    ];
    for (offset, (domain, initial)) in sidechain.iter().enumerate() {
        let spec = &specs[3 + offset];
        assert_eq!(spec.domain, *domain, "domain of parameter {}", 3 + offset);
        assert_eq!(
            spec.initial,
            *initial,
            "initial of parameter {}",
            3 + offset
        );
    }
    // The sidechain initials ride the settings, not fixed constants.
    let requested = SidechainSettings {
        source: SidechainSource::External,
        audition: true,
        hpf_enabled: true,
        hpf_freq_hz: 500.0,
        lpf_enabled: true,
        lpf_freq_hz: 8_000.0,
        stereo_link: 0.25,
    };
    let specs = Limiter::parameters(
        PROCESSOR,
        LimiterSettings {
            sidechain: requested,
            ..LimiterSettings::default()
        },
    );
    assert_eq!(specs[3].initial, ParamValue::Int(2));
    assert_eq!(specs[4].initial, ParamValue::Bool(true));
    assert_eq!(specs[5].initial, ParamValue::Bool(true));
    assert_eq!(specs[6].initial, ParamValue::Float(500.0));
    assert_eq!(specs[7].initial, ParamValue::Bool(true));
    assert_eq!(specs[8].initial, ParamValue::Float(8_000.0));
    assert_eq!(specs[9].initial, ParamValue::Float(0.25));
}

#[test]
fn resolve_settings_backfills_every_sidechain_parameter_by_id() {
    // Int decoding through the source mapping, including the out-of-domain
    // fallback to Auto that a corrupt control value takes.
    assert_eq!(
        resolve_with(&[(Limiter::SC_SOURCE, ParamValue::Int(0))])
            .sidechain
            .source,
        SidechainSource::Auto
    );
    assert_eq!(
        resolve_with(&[(Limiter::SC_SOURCE, ParamValue::Int(1))])
            .sidechain
            .source,
        SidechainSource::Internal
    );
    assert_eq!(
        resolve_with(&[(Limiter::SC_SOURCE, ParamValue::Int(2))])
            .sidechain
            .source,
        SidechainSource::External
    );
    assert_eq!(
        resolve_with(&[(Limiter::SC_SOURCE, ParamValue::Int(7))])
            .sidechain
            .source,
        SidechainSource::Auto
    );
    // The Bool switches and the Float frequencies/link backfill by id too.
    let resolved = resolve_with(&[
        (Limiter::SC_AUDITION, ParamValue::Bool(true)),
        (Limiter::SC_HPF_ENABLED, ParamValue::Bool(true)),
        (Limiter::SC_HPF_FREQ, ParamValue::Float(500.0)),
        (Limiter::SC_LPF_ENABLED, ParamValue::Bool(true)),
        (Limiter::SC_LPF_FREQ, ParamValue::Float(8_000.0)),
        (Limiter::SC_LINK, ParamValue::Float(0.25)),
    ]);
    assert_eq!(
        resolved.sidechain,
        SidechainSettings {
            source: SidechainSource::Auto,
            audition: true,
            hpf_enabled: true,
            hpf_freq_hz: 500.0,
            lpf_enabled: true,
            lpf_freq_hz: 8_000.0,
            stereo_link: 0.25,
        }
    );
    // Untouched ids keep the settings fallback: every pre-sidechain field is
    // asserted one by one so a misrouted intent cannot slip through (the
    // task-12a review's lesson about dropped fields).
    let resolved = resolve_with(&[(Limiter::INPUT_GAIN, ParamValue::Float(6.0))]);
    assert_eq!(resolved.input_gain_db, 6.0);
    assert_eq!(resolved.threshold_db, -1.0);
    assert_eq!(resolved.release_ms, 50.0);
    assert_eq!(resolved.sidechain, SidechainSettings::default());
}

#[test]
fn validate_parameters_rejects_broken_sidechain_schemas() {
    // The default table passes.
    assert_eq!(validate_schema(default_schema()), Ok(()));

    // Missing any of the new ids is a MissingParameter like the floats.
    for id in [
        Limiter::SC_SOURCE,
        Limiter::SC_AUDITION,
        Limiter::SC_HPF_ENABLED,
        Limiter::SC_HPF_FREQ,
        Limiter::SC_LPF_ENABLED,
        Limiter::SC_LPF_FREQ,
        Limiter::SC_LINK,
    ] {
        let mut specs = default_schema();
        specs.remove(schema_index(&specs, id));
        assert_eq!(
            validate_schema(specs),
            Err(ProcessorError::MissingParameter),
            "missing parameter {id:?}"
        );
    }

    // A Bool switch bound as a Float is a schema desync (caught at presence).
    let mut specs = default_schema();
    let index = schema_index(&specs, Limiter::SC_AUDITION);
    specs[index].domain = ParamDomain::Float { min: 0.0, max: 1.0 };
    specs[index].initial = ParamValue::Float(0.0);
    assert_eq!(
        validate_schema(specs),
        Err(ProcessorError::MissingParameter),
        "Bool parameter with a Float domain"
    );

    // So is the Int source bound as a Float.
    let mut specs = default_schema();
    let index = schema_index(&specs, Limiter::SC_SOURCE);
    specs[index].domain = ParamDomain::Float { min: 0.0, max: 2.0 };
    specs[index].initial = ParamValue::Float(0.0);
    assert_eq!(
        validate_schema(specs),
        Err(ProcessorError::MissingParameter),
        "Int parameter with a Float domain"
    );

    // An Int domain other than exactly { 0..=2 } is a domain error. The
    // initial always matches the replacement domain so the parameter channel
    // itself accepts the table and the kernel's own check is what rejects it.
    for (domain, initial) in [
        (ParamDomain::Int { min: 0, max: 3 }, ParamValue::Int(0)),
        (ParamDomain::Int { min: -1, max: 2 }, ParamValue::Int(0)),
        (ParamDomain::Bool, ParamValue::Bool(false)),
    ] {
        let mut specs = default_schema();
        let index = schema_index(&specs, Limiter::SC_SOURCE);
        specs[index].domain = domain;
        specs[index].initial = initial;
        assert_eq!(
            validate_schema(specs),
            Err(ProcessorError::InvalidParameterDomain),
            "source domain {domain:?}"
        );
    }

    // A Bool switch bound as an Int domain is the mirrored schema desync; the
    // initial still satisfies the channel, so this reaches the kernel's own
    // shape check.
    let mut specs = default_schema();
    let index = schema_index(&specs, Limiter::SC_AUDITION);
    specs[index].domain = ParamDomain::Int { min: 0, max: 1 };
    specs[index].initial = ParamValue::Int(0);
    assert_eq!(
        validate_schema(specs),
        Err(ProcessorError::InvalidParameterDomain),
        "Bool parameter with an Int domain"
    );

    // A frequency domain reaching outside 20..=20_000 is rejected on either
    // side, and the link domain must stay inside 0..=1 — upper and lower
    // exceedance for each Float domain, symmetric.
    for (id, domain, label) in [
        (
            Limiter::SC_HPF_FREQ,
            ParamDomain::Float {
                min: 0.0,
                max: 24_000.0,
            },
            "HPF domain above 20 kHz",
        ),
        (
            Limiter::SC_HPF_FREQ,
            ParamDomain::Float {
                min: 10.0,
                max: 20_000.0,
            },
            "HPF domain below 20 Hz",
        ),
        (
            Limiter::SC_LPF_FREQ,
            ParamDomain::Float {
                min: 20.0,
                max: 24_000.0,
            },
            "LPF domain above 20 kHz",
        ),
        (
            Limiter::SC_LPF_FREQ,
            ParamDomain::Float {
                min: 10.0,
                max: 20_000.0,
            },
            "LPF domain below 20 Hz",
        ),
        (
            Limiter::SC_LINK,
            ParamDomain::Float { min: 0.0, max: 2.0 },
            "link domain above 1",
        ),
        (
            Limiter::SC_LINK,
            ParamDomain::Float {
                min: -1.0,
                max: 1.0,
            },
            "link domain below 0",
        ),
    ] {
        let mut specs = default_schema();
        let index = schema_index(&specs, id);
        specs[index].domain = domain;
        assert_eq!(
            validate_schema(specs),
            Err(ProcessorError::InvalidParameterDomain),
            "{label}"
        );
    }

    // Degenerate float domains — `min > max` or non-finite endpoints — are
    // refused by the parameter channel itself: `accepts` demands a finite,
    // ordered range for ANY initial, so the kernel's identical guard is
    // masked one layer earlier on the live path and these cells pin the
    // channel rejection.
    for (id, domain, label) in [
        (
            Limiter::SC_LINK,
            ParamDomain::Float {
                min: 0.5,
                max: 0.25,
            },
            "link min above max",
        ),
        (
            Limiter::SC_LINK,
            ParamDomain::Float {
                min: 0.0,
                max: f64::INFINITY,
            },
            "link infinite max",
        ),
        (
            Limiter::SC_HPF_FREQ,
            ParamDomain::Float {
                min: 500.0,
                max: 100.0,
            },
            "HPF min above max",
        ),
        (
            Limiter::SC_HPF_FREQ,
            ParamDomain::Float {
                min: f64::NAN,
                max: 20_000.0,
            },
            "HPF NaN min",
        ),
        (
            Limiter::SC_LPF_FREQ,
            ParamDomain::Float {
                min: 500.0,
                max: 100.0,
            },
            "LPF min above max",
        ),
        (
            Limiter::SC_LPF_FREQ,
            ParamDomain::Float {
                min: 20.0,
                max: f64::INFINITY,
            },
            "LPF infinite max",
        ),
    ] {
        let mut specs = default_schema();
        let index = schema_index(&specs, id);
        specs[index].domain = domain;
        let error = parameter_channel(specs, 1, 1, 4, 16)
            .err()
            .expect("the channel must refuse a degenerate domain");
        assert_eq!(error, ControlError::InvalidConfiguration, "{label}");
    }
}

#[test]
fn validate_io_admits_the_sidechain_matrix_within_the_channel_budget() {
    // A feed of width 1, 2 or 4 is accepted: the conditioner adapts it.
    for &feed_width in &[1_usize, 2, 4] {
        let io = prepared_io(4, &[(1, feed_width)]);
        assert_eq!(
            RtProcessor::<f64>::validate_io(&Limiter::new(4), &io),
            Ok(()),
            "feed width {feed_width}"
        );
    }
    // Two inputs without a bound port 1 are a numbering gap — the shape the
    // arena cannot build for a zero-width feed (slots are at least mono), so
    // it stands in for that cell of the contract matrix.
    let io = prepared_io(4, &[(2, 1)]);
    assert_eq!(
        RtProcessor::<f64>::validate_io(&Limiter::new(4), &io),
        Err(ProcessorError::InvalidIo),
        "unbound port 1 under two inputs"
    );
    // A third input port is rejected.
    let io = prepared_io(4, &[(1, 1), (2, 1)]);
    assert_eq!(
        RtProcessor::<f64>::validate_io(&Limiter::new(4), &io),
        Err(ProcessorError::InvalidIo),
        "port 2 present"
    );
    // The main width may not exceed the budget prepared at construction, and
    // the exact budget passes.
    let io = prepared_io(4, &[(1, 1)]);
    assert_eq!(
        RtProcessor::<f64>::validate_io(&Limiter::new(2), &io),
        Err(ProcessorError::InvalidIo),
        "main width above the budget"
    );
    assert_eq!(
        RtProcessor::<f64>::validate_io(&Limiter::new(4), &io),
        Ok(()),
        "main width at the budget"
    );
    // No sidechain feed at all: port 0 alone, separate or in place.
    let io = prepared_io(2, &[]);
    assert_eq!(
        RtProcessor::<f64>::validate_io(&Limiter::new(2), &io),
        Ok(()),
        "main only, separate"
    );
    let arena = BufferArena::<f64>::new(
        &[BufferSlotLayout {
            channels: 2,
            capacity_frames: 8,
        }],
        4096,
    )
    .unwrap();
    let io = arena
        .prepare_io(&[PortAccess::InPlace {
            input: 0,
            output: 0,
            slot: arena.slot(0).unwrap(),
        }])
        .unwrap();
    assert_eq!(
        RtProcessor::<f64>::validate_io(&Limiter::new(2), &io),
        Ok(()),
        "main only, in place"
    );
}

#[test]
fn limiter_declares_dynamic_sidechain_io() {
    assert!(RtProcessor::<f64>::supports_dynamic_sidechain_io(
        &Limiter::new(2)
    ));
}

#[test]
fn settings_deserialization_defaults_the_sidechain_and_rejects_unknown_keys() {
    use super::sidechain::wire::{self, Value};
    // A pre-sidechain settings map has no `sidechain` key; the container
    // default fills it, so old projects keep the frozen behaviour.
    let settings = wire::from_fields::<LimiterSettings>(&[
        ("threshold_db", Value::Num(-12.0)),
        ("release_ms", Value::Num(30.0)),
        ("input_gain_db", Value::Num(1.5)),
    ])
    .unwrap();
    assert_eq!(settings.threshold_db, -12.0);
    assert_eq!(settings.release_ms, 30.0);
    assert_eq!(settings.input_gain_db, 1.5);
    assert_eq!(settings.sidechain, SidechainSettings::default());
    // Unknown keys are still rejected. Only the error kind is pinned: serde's
    // wording may change across upgrades, so the assertion stays on is_err().
    let error = wire::from_fields::<LimiterSettings>(&[("bogus", Value::Bool(true))]);
    assert!(error.is_err());
}

// ---------------------------------------------------------------------------
// Frame loop (S3a-6b): the limiter detector conditioned by the sidechain
// front end.
// ---------------------------------------------------------------------------

/// The kernel-default limiter shape: instant release, so every case reads its
/// state off a single settled frame (the attack is immediate by design).
fn immediate() -> LimiterSettings {
    LimiterSettings {
        threshold_db: -12.0,
        release_ms: 0.0,
        ..LimiterSettings::default()
    }
}

fn db(value: f64) -> f64 {
    10.0_f64.powf(value / 20.0)
}

fn close(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 2e-6, "{actual} != {expected}");
}

/// The signal as the arena stores it for `S`: the pass-through claims compare
/// against this, since an f32 seed narrows the f64 test signal.
fn seeded<S: ProcessingSample>(channels: &[Vec<f64>]) -> Vec<Vec<f64>> {
    channels
        .iter()
        .map(|channel| {
            channel
                .iter()
                .map(|&sample| S::from_f64(sample).to_f64())
                .collect()
        })
        .collect()
}

/// Native builds compare bit for bit; Miri's software libm varies between two
/// calls in the same process, so equality claims relax to the same 1e-12
/// tolerance the golden tests' `assert_chunkings_match` uses.
fn assert_equal(actual: &[f64], expected: &[f64]) {
    assert_eq!(actual.len(), expected.len());
    for (index, (actual, expected)) in actual.iter().zip(expected).enumerate() {
        if cfg!(miri) {
            assert!(
                (actual - expected).abs() < 1e-12,
                "frame {index}: {actual} != {expected}"
            );
        } else {
            assert_eq!(actual, expected, "frame {index}");
        }
    }
}

/// Renders the main input plus an optional sidechain feed through one
/// limiter. `side` rides port 1 (`None` keeps the port unconnected, so an
/// `Auto` source detects internally); its outer slice is the feed's channel
/// count and may have any nonzero width. `events` are `(parameter, frame,
/// value, ramp_frames)` parameter switches at their absolute frame; a zero
/// ramp jumps instantly while a longer one interpolates, and the runtime is
/// segmented so a mid-chunk event splits the render there.
fn render<S: ProcessingSample>(
    settings: LimiterSettings,
    main: &[Vec<f64>],
    side: Option<&[Vec<f64>]>,
    chunks: &[usize],
    in_place: bool,
    events: &[(ParameterId, u64, ParamValue, u32)],
    sr: f64,
) -> Vec<Vec<f64>> {
    let frames = main[0].len();
    assert_eq!(chunks.iter().sum::<usize>(), frames);
    assert!(events.windows(2).all(|pair| pair[0].1 <= pair[1].1));
    let channels = main.len();
    let side_width = side.map_or(0, |side| side.len());
    let mut layouts = vec![
        BufferSlotLayout {
            channels,
            capacity_frames: frames,
        },
        BufferSlotLayout {
            channels,
            capacity_frames: frames,
        },
    ];
    if side_width > 0 {
        layouts.push(BufferSlotLayout {
            channels: side_width,
            capacity_frames: frames,
        });
    }
    let mut arena = BufferArena::<S>::new(&layouts, 1 << 20).unwrap();
    let main_input = arena.slot(0).unwrap();
    let output = arena.slot(usize::from(!in_place)).unwrap();
    let side_slot = side.map(|_| arena.slot(2).unwrap());
    for (slot, signal) in [
        (main_input, Some(main)),
        (side_slot.unwrap_or(main_input), side),
    ] {
        let Some(signal) = signal else { continue };
        let seed = arena
            .prepare_io(&[PortAccess::Write { port: 0, slot }])
            .unwrap();
        arena
            .with_io(&seed, 0..frames, |io| {
                let ProcessIo::Separate { mut outputs, .. } = io else {
                    panic!("expected separate IO")
                };
                for (destination, source) in outputs.get_mut(0).unwrap().channels_mut().zip(signal)
                {
                    for (destination, &source) in destination.iter_mut().zip(source) {
                        *destination = S::from_f64(source);
                    }
                }
            })
            .unwrap();
    }
    let mut ports = if in_place {
        vec![PortAccess::InPlace {
            input: 0,
            output: 0,
            slot: main_input,
        }]
    } else {
        vec![
            PortAccess::Read {
                port: 0,
                slot: main_input,
            },
            PortAccess::Write {
                port: 0,
                slot: output,
            },
        ]
    };
    if let Some(slot) = side_slot {
        ports.push(PortAccess::Read { port: 1, slot });
    }
    let io = arena.prepare_io(&ports).unwrap();
    let (mut control, mut parameters) = parameter_channel(
        Limiter::parameters(PROCESSOR, settings).to_vec(),
        1,
        1,
        16,
        frames as u64 + 1,
    )
    .unwrap();
    for (index, &(parameter, at, value, ramp_frames)) in events.iter().enumerate() {
        assert_eq!(
            control
                .submit(
                    ParameterRequest {
                        request_id: index as u64 + 1,
                        plan_revision: 1,
                        timeline_epoch: 1,
                        target: ParameterKey {
                            processor: PROCESSOR,
                            parameter
                        },
                        at: ApplyAt::Frame(at),
                        value,
                        ramp_frames,
                    },
                    0,
                )
                .code,
            ReplyCode::Accepted,
            "event {index} rejected"
        );
    }
    let bindings = parameters.bindings(PROCESSOR);
    let mut limiter = Limiter::new(channels);
    RtProcessor::<S>::validate_io(&limiter, &io).unwrap();
    RtProcessor::<S>::validate_parameters(&limiter, parameters.view(&bindings)).unwrap();
    let mut start = 0;
    for &count in chunks {
        let chunk_end = start + count;
        let mut now = start;
        while now < chunk_end {
            // Apply every event scheduled up to `now`, then render up to the
            // next scheduled switch (or the chunk end).
            let mut remaining = 16;
            let end =
                parameters.next_segment_end(now as u64, chunk_end as u64, &mut remaining) as usize;
            let ctx = ProcessContext {
                timeline_start: now as u64,
                frames: end - now,
                processing_sr: sr,
                ..CONTEXT
            };
            arena
                .with_io(&io, now..end, |io| {
                    limiter.process(
                        &ctx,
                        io,
                        parameters.view(&bindings),
                        crate::signal::ProcessSignals::empty(&mut ()),
                    )
                })
                .unwrap();
            parameters.advance(end - now);
            now = end;
        }
        start = chunk_end;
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
                panic!("expected read-only IO")
            };
            inputs
                .get(0)
                .unwrap()
                .channels()
                .map(|channel| channel.iter().map(|sample| sample.to_f64()).collect())
                .collect()
        })
        .unwrap()
}

#[test]
fn the_detection_source_selects_between_main_and_feed() {
    fn check<S: ProcessingSample>() {
        const SR: f64 = 1_000.0;
        const FRAMES: usize = 5;
        // The main sine rides at 0.25, a hair under the -12 dB threshold
        // (0.2512), so internal detection never ducks it; the feed rides at
        // 1.0, well above it. Frame 2 is the shared sine peak.
        let sine = |amplitude: f64| {
            (0..FRAMES)
                .map(|frame| amplitude * (std::f64::consts::TAU * 125.0 * frame as f64 / SR).sin())
                .collect::<Vec<_>>()
        };
        let main = vec![sine(0.25)];
        let stored = seeded::<S>(&main);
        let feed = vec![sine(1.0)];
        // Forced external triggers on the feed: the main sine is ducked to
        // the threshold at the shared peak.
        let forced = LimiterSettings {
            sidechain: SidechainSettings {
                source: SidechainSource::External,
                ..SidechainSettings::default()
            },
            ..immediate()
        };
        let output = render::<S>(
            forced,
            &main,
            Some(feed.as_slice()),
            &[FRAMES],
            false,
            &[],
            SR,
        );
        close(output[0][2], 0.25 * db(-12.0));
        // Auto follows the connected feed the same way.
        let output = render::<S>(
            immediate(),
            &main,
            Some(feed.as_slice()),
            &[FRAMES],
            false,
            &[],
            SR,
        );
        close(output[0][2], 0.25 * db(-12.0));
        // Forced internal ignores the same loud feed: the main amplitude sits
        // below the threshold, so nothing ducks and the signal passes
        // untouched.
        let internal = LimiterSettings {
            sidechain: SidechainSettings {
                source: SidechainSource::Internal,
                ..SidechainSettings::default()
            },
            ..immediate()
        };
        let output = render::<S>(
            internal,
            &main,
            Some(feed.as_slice()),
            &[FRAMES],
            false,
            &[],
            SR,
        );
        assert_equal(&output[0], &stored[0]);
        // Without a feed the same main amplitude passes untouched too: the
        // detector must not duck a below-threshold input on its own.
        let output = render::<S>(immediate(), &main, None, &[FRAMES], false, &[], SR);
        assert_equal(&output[0], &stored[0]);
    }
    check::<f64>();
    check::<f32>();
}

#[test]
fn forced_external_without_a_feed_detects_silence_and_still_applies_the_input_gain() {
    fn check<S: ProcessingSample>() {
        // Forced external with no connected feed detects silence, so nothing
        // ducks: the output is exactly the input through the input gain, with
        // the limiter gain sitting at unity.
        let loud = vec![vec![1.0; 4]];
        let stored = seeded::<S>(&loud);
        let forced = LimiterSettings {
            input_gain_db: 6.0,
            sidechain: SidechainSettings {
                source: SidechainSource::External,
                ..SidechainSettings::default()
            },
            ..immediate()
        };
        let output = render::<S>(forced, &loud, None, &[4], false, &[], 48_000.0);
        let gained: Vec<f64> = stored[0]
            .iter()
            .map(|&sample| S::from_f64(sample * db(6.0)).to_f64())
            .collect();
        assert_equal(&output[0], &gained);
    }
    check::<f64>();
    check::<f32>();
}

#[test]
fn stereo_link_decides_between_per_channel_and_shared_detectors() {
    fn check<S: ProcessingSample>() {
        // Left loud (1.0, above the -12 dB threshold), right quiet but
        // audible (0.01, below it): unlinked, each channel's own level drives
        // its own limiter, so the left is ducked to the threshold and the
        // right passes untouched; linked, the loud level ducks both channels
        // by the same gain.
        let mixed = vec![vec![1.0; 4], vec![0.01; 4]];
        let input = seeded::<S>(&mixed);
        let unlinked = LimiterSettings {
            sidechain: SidechainSettings {
                stereo_link: 0.0,
                ..SidechainSettings::default()
            },
            ..immediate()
        };
        let output = render::<S>(unlinked, &mixed, None, &[4], false, &[], 48_000.0);
        // The loud channel must actually duck: the matrix would be dead if
        // the detector never left unity.
        close(output[0][3], db(-12.0));
        // The quiet channel sits below the threshold on its own level, so it
        // passes untouched through the same rounding the kernel applies.
        assert_equal(&output[1], &input[1]);
        // Linked, the loud level drives one gain for both channels: the
        // quiet channel is dragged under the threshold with the loud one.
        let output = render::<S>(immediate(), &mixed, None, &[4], false, &[], 48_000.0);
        close(output[0][3], db(-12.0));
        let ducked: Vec<f64> = input[1]
            .iter()
            .map(|&sample| S::from_f64(sample * db(-12.0)).to_f64())
            .collect();
        assert_equal(&output[1], &ducked);
    }
    check::<f64>();
    check::<f32>();
}

#[test]
fn partial_link_blends_the_quiet_channel_toward_the_loudest() {
    fn check<S: ProcessingSample>() {
        // Left at full scale, right at -16 dB against the -12 dB threshold:
        // only the midpoint pins the geometric blend. Link 0 leaves the
        // quiet channel under the threshold on its own level (unity), link
        // 0.5 lifts its peak to the blend db(-8), over the threshold, and
        // link 1 lifts it to the loud full scale.
        let mixed = vec![vec![1.0; 4], vec![db(-16.0); 4]];
        let input = seeded::<S>(&mixed);
        let at_link = |link: f64| {
            render::<S>(
                LimiterSettings {
                    sidechain: SidechainSettings {
                        stereo_link: link,
                        ..SidechainSettings::default()
                    },
                    ..immediate()
                },
                &mixed,
                None,
                &[4],
                false,
                &[],
                48_000.0,
            )
        };
        // The loud channel ducks to the threshold under every link: the
        // matrix would be dead if the detector never left unity.
        for link in [0.0, 0.5, 1.0] {
            let output = at_link(link);
            close(output[0][3], db(-12.0));
        }
        // Unlinked, the quiet channel sits below the threshold on its own
        // level and passes untouched through the same rounding the kernel
        // applies.
        let output = at_link(0.0);
        assert_equal(&output[1], &input[1]);
        // Midpoint link blends the peaks geometrically:
        // sqrt(1.0 * db(-16)) = db(-8), above the threshold, so the quiet
        // channel ducks by the threshold-to-peak ratio db(-12) / db(-8) =
        // db(-4), landing at db(-20).
        let output = at_link(0.5);
        close(output[1][3], db(-16.0) * db(-4.0));
        // Fully linked, the loud peak drives the shared detector: the quiet
        // channel takes the loud channel's db(-12) duck, landing at db(-28).
        let output = at_link(1.0);
        close(output[1][3], db(-16.0) * db(-12.0));
    }
    check::<f64>();
    check::<f32>();
}

#[test]
fn input_gain_folds_into_the_detection_before_the_threshold() {
    fn check<S: ProcessingSample>() {
        // A -18 dB level alone sits under the -12 dB threshold; with a
        // +12 dB input gain folded into the detection it rises to -6 dB and
        // must duck on both detector paths (link 0 feeds each slot its own
        // gained peak, link 1 folds the maximum). The input gain also rides
        // the output once, so the ducked level lands back at the threshold:
        // db(-18) * db(12) * db(-6) = db(-12).
        let quiet = vec![vec![db(-18.0); 4]];
        for link in [0.0, 1.0] {
            let output = render::<S>(
                LimiterSettings {
                    input_gain_db: 12.0,
                    sidechain: SidechainSettings {
                        stereo_link: link,
                        ..SidechainSettings::default()
                    },
                    ..immediate()
                },
                &quiet,
                None,
                &[4],
                false,
                &[],
                48_000.0,
            );
            close(output[0][3], db(-12.0));
        }
    }
    check::<f64>();
    check::<f32>();
}

#[test]
fn the_sidechain_hpf_removes_low_energy_before_detection() {
    fn check<S: ProcessingSample>() {
        const SR: f64 = 48_000.0;
        const FRAMES: usize = 1_300;
        // A 50 Hz sine at full scale through a 1 kHz HPF never reaches the
        // -12 dB threshold, so nothing ducks: the output rides untouched.
        // Frame 1200 is a sine peak, deep in the settled steady state.
        let sine: Vec<f64> = (0..FRAMES)
            .map(|frame| (std::f64::consts::TAU * 50.0 * frame as f64 / SR).sin())
            .collect();
        let input = vec![sine.clone()];
        let stored = seeded::<S>(&input);
        let filtered = LimiterSettings {
            sidechain: SidechainSettings {
                hpf_enabled: true,
                hpf_freq_hz: 1_000.0,
                ..SidechainSettings::default()
            },
            ..immediate()
        };
        let removed = render::<S>(filtered, &input, None, &[FRAMES], false, &[], SR);
        assert_equal(&removed[0], &stored[0]);
        // With the filter off the same peak ducks to the threshold; the two
        // runs are far apart at that frame.
        let passed = render::<S>(immediate(), &input, None, &[FRAMES], false, &[], SR);
        close(passed[0][1_200], db(-12.0));
        assert!(
            (removed[0][1_200] - passed[0][1_200]).abs() > 0.5,
            "the HPF did not change the detector's view"
        );
    }
    check::<f64>();
    check::<f32>();
}

#[test]
fn the_sidechain_lpf_removes_high_energy_before_detection() {
    fn check<S: ProcessingSample>() {
        const SR: f64 = 48_000.0;
        const FRAMES: usize = 1_300;
        // The dual cell: a 1 kHz sine at full scale through a 50 Hz LPF never
        // reaches the threshold, so nothing ducks; disabling the filter ducks
        // the same peak (frame 1212 is the sine peak) to the threshold.
        let sine: Vec<f64> = (0..FRAMES)
            .map(|frame| (std::f64::consts::TAU * 1_000.0 * frame as f64 / SR).sin())
            .collect();
        let input = vec![sine.clone()];
        let stored = seeded::<S>(&input);
        let filtered = LimiterSettings {
            sidechain: SidechainSettings {
                lpf_enabled: true,
                lpf_freq_hz: 50.0,
                ..SidechainSettings::default()
            },
            ..immediate()
        };
        let removed = render::<S>(filtered, &input, None, &[FRAMES], false, &[], SR);
        assert_equal(&removed[0], &stored[0]);
        let passed = render::<S>(immediate(), &input, None, &[FRAMES], false, &[], SR);
        close(passed[0][1_212], db(-12.0));
        assert!(
            (removed[0][1_212] - passed[0][1_212]).abs() > 0.5,
            "the LPF did not change the detector's view"
        );
    }
    check::<f64>();
    check::<f32>();
}

#[test]
fn audition_crossfades_toward_the_detector_and_back() {
    fn check<S: ProcessingSample>() {
        const SR: f64 = 48_000.0;
        const FRAMES: usize = 1_200;
        // Quiet main below the threshold, loud mono feed: the feed ducks the
        // plain path to the threshold while the detector signal rides at 1.0,
        // so the crossfade travels a known ~1.0-amplitude interval with each
        // moving frame advancing at most one linear step of it.
        let main = vec![vec![0.01; FRAMES], vec![0.01; FRAMES]];
        let feed = vec![vec![1.0; FRAMES]];
        let events = [
            (Limiter::SC_AUDITION, 2, ParamValue::Bool(true), 0),
            (Limiter::SC_AUDITION, 600, ParamValue::Bool(false), 0),
        ];
        let output = render::<S>(
            immediate(),
            &main,
            Some(feed.as_slice()),
            &[600, 600],
            false,
            &events,
            SR,
        );
        let reference = render::<S>(
            immediate(),
            &main,
            Some(feed.as_slice()),
            &[600, 600],
            false,
            &[],
            SR,
        );
        let bound = (1.0 / (0.005 * SR)) * (1.0 - 0.01 * db(-12.0));
        for window in output[0].windows(2).take(840) {
            assert!(
                (window[1] - window[0]).abs() <= bound + 1e-6,
                "{} -> {} beyond the crossfade step {bound}",
                window[0],
                window[1]
            );
        }
        // The plateau proves the crossfade actually engaged: at full mix the
        // output rides the detector signal (1.0), far away from the plain
        // reference (the ducked quiet main) — an audition that never mixed in
        // would sit on the reference everywhere.
        assert!(
            (output[0][500] - reference[0][500]).abs() > 0.5,
            "audition never left the plain path: {} vs {}",
            output[0][500],
            reference[0][500]
        );
        // After the 5 ms ramp back down the mix lands on exactly 0.0 and the
        // plain path resumes: identical to the render that never auditioned.
        assert_equal(&output[0][860..], &reference[0][860..]);
    }
    check::<f64>();
    check::<f32>();
}

#[test]
fn leaving_the_linked_path_carries_the_running_release() {
    fn check<S: ProcessingSample>() {
        // A 2 ms release at 1 kHz makes slot 0's history visible: both
        // channels duck for two frames at full scale (the attack is instant),
        // then ride a quiet level, so the linked gain is mid-release when the
        // link drops to zero at frame 4. Both channels then sit at the same
        // quiet level, so every per-channel peak equals the linked one and
        // the seeded slots must continue the release curve exactly where it
        // is.
        let settings = LimiterSettings {
            release_ms: 2.0,
            ..immediate()
        };
        let mut levels = vec![1.0; 8];
        levels[2..].fill(0.01);
        let loud = vec![levels.clone(), levels.clone()];
        let events = [(Limiter::SC_LINK, 4, ParamValue::Float(0.0), 0)];
        let switched = render::<S>(settings, &loud, None, &[4, 4], false, &events, 1_000.0);
        let linked = render::<S>(settings, &loud, None, &[4, 4], false, &[], 1_000.0);
        // Frames 0..4 share the linked run, and the first frame after the
        // switch matches staying linked bit for bit — a reset envelope would
        // restart the release from unity.
        assert_equal(&switched[0][..4], &linked[0][..4]);
        assert_equal(&switched[0][4..], &linked[0][4..]);
        // Channel 1 is what pins the slot 0 → rest seed (R-ae): unseeded, its
        // gain sits at unity (a fresh slot never ducks on the quiet level)
        // and forks off the linked release curve here.
        assert_equal(&switched[1][4..], &linked[1][4..]);
        // The continuation claim needs the gain to actually be mid-release at
        // the switch: well below the unity a fresh slot would sit at.
        assert!(
            switched[0][4] < 0.01 * 0.99,
            "gain was not mid-release at the switch: {}",
            switched[0][4]
        );
    }
    check::<f64>();
    check::<f32>();
}

#[test]
fn separate_and_in_place_transports_read_the_feed_identically() {
    fn check<S: ProcessingSample>() {
        // A quiet stereo main and a loud mono feed: only the feed can duck
        // the limiter, so each transport's output proves it read the feed,
        // and the two must agree exactly.
        let main = vec![vec![0.01; 4], vec![0.01; 4]];
        let feed = vec![vec![1.0; 4]];
        let separate = render::<S>(
            immediate(),
            &main,
            Some(feed.as_slice()),
            &[4],
            false,
            &[],
            48_000.0,
        );
        let in_place = render::<S>(
            immediate(),
            &main,
            Some(feed.as_slice()),
            &[4],
            true,
            &[],
            48_000.0,
        );
        for channel in &separate {
            close(channel[3], 0.01 * db(-12.0));
        }
        for (actual, expected) in separate.iter().zip(&in_place) {
            assert_equal(actual, expected);
        }
    }
    check::<f64>();
    check::<f32>();
}

/// Renders the two-stage link scenario at f64 over 12 frames at 1 kHz: the
/// first six frames run fully unlinked with each channel loud (`true`, ducked
/// ~12 dB) or silent (`false`), the link returns to 1 at frame 6 and each
/// channel takes its `linked` loudness from there. Returns the published
/// reading after the unlinked block and after the linked one, observed
/// through the real reduction signal — the surface R-p governs.
fn published_around_the_link_return(unlinked: [bool; 2], linked: [bool; 2]) -> (f32, f32) {
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let topic = bus
        .register_latest_value("limiter/sidechain/reduction", 0.0_f32)
        .unwrap();
    let (control, mut host) = bus.create_host(2).unwrap();
    let key = control.new_binding().unwrap();
    let publisher = control.prepare(&topic, key).unwrap();
    let update = control.prepare_update(&[publisher.erase()]).unwrap();
    let op = update.op_bindings(key).unwrap();
    drop(host.activate(update).unwrap());
    let settings = LimiterSettings {
        sidechain: SidechainSettings {
            stereo_link: 0.0,
            ..SidechainSettings::default()
        },
        ..immediate()
    };
    let (mut control, mut parameters) = parameter_channel(
        Limiter::parameters(PROCESSOR, settings).to_vec(),
        1,
        1,
        16,
        16,
    )
    .unwrap();
    assert_eq!(
        control
            .submit(
                ParameterRequest {
                    request_id: 1,
                    plan_revision: 1,
                    timeline_epoch: 1,
                    target: ParameterKey {
                        processor: PROCESSOR,
                        parameter: Limiter::SC_LINK
                    },
                    at: ApplyAt::Frame(6),
                    value: ParamValue::Float(1.0),
                    ramp_frames: 0,
                },
                0,
            )
            .code,
        ReplyCode::Accepted
    );
    let bindings = parameters.bindings(PROCESSOR);
    let mut limiter = Limiter::with_signal(2, publisher);
    let mut arena = BufferArena::<f64>::new(
        &[
            BufferSlotLayout {
                channels: 2,
                capacity_frames: 12,
            },
            BufferSlotLayout {
                channels: 2,
                capacity_frames: 12,
            },
        ],
        4096,
    )
    .unwrap();
    let input = arena.slot(0).unwrap();
    let output = arena.slot(1).unwrap();
    let seed = arena
        .prepare_io(&[PortAccess::Write {
            port: 0,
            slot: input,
        }])
        .unwrap();
    arena
        .with_io(&seed, 0..12, |io| {
            let ProcessIo::Separate { mut outputs, .. } = io else {
                panic!("expected separate IO")
            };
            let mut block = outputs.get_mut(0).unwrap();
            // Loud channels duck their slots, silent ones leave them at
            // unity; the level switch lands on the same frame as the link
            // switch.
            for (index, (before, after)) in unlinked.iter().zip(linked).enumerate() {
                let channel = block.channel_mut(index);
                channel[..6].fill(f64::from(*before));
                channel[6..].fill(f64::from(after));
            }
        })
        .unwrap();
    let io = arena
        .prepare_io(&[
            PortAccess::Read {
                port: 0,
                slot: input,
            },
            PortAccess::Write {
                port: 0,
                slot: output,
            },
        ])
        .unwrap();
    RtProcessor::<f64>::validate_io(&limiter, &io).unwrap();
    RtProcessor::<f64>::validate_parameters(&limiter, parameters.view(&bindings)).unwrap();
    // Subscribed before the first begin_block, so demand is active in both
    // blocks and the publish path really runs.
    let mut subscriber = bus.subscribe(&topic, Default::default()).unwrap();
    let mut readings = [0.0_f32; 2];
    let mut start = 0;
    for (stage, count) in [6, 6].into_iter().enumerate() {
        host.begin_block();
        let mut remaining = 16;
        assert_eq!(
            parameters.next_segment_end(start as u64, (start + count) as u64, &mut remaining),
            (start + count) as u64,
        );
        let ctx = ProcessContext {
            timeline_start: start as u64,
            frames: count,
            processing_sr: 1_000.0,
            ..CONTEXT
        };
        arena
            .with_io(&io, start..start + count, |io| {
                limiter.process(&ctx, io, parameters.view(&bindings), host.scope(&op).into())
            })
            .unwrap();
        parameters.advance(count);
        start += count;
        crate::test_support::pump(&mut bus);
        readings[stage] = subscriber
            .read_latest()
            .map(|reading| reading.value)
            .expect("the reduction published every block");
    }
    (readings[0], readings[1])
}

#[test]
fn the_linked_reading_follows_slot_0_through_a_both_channel_release() {
    // Both channels sit loud while unlinked, so every slot ends the stretch
    // ducked: once the link returns and the signal stops, the reading must
    // follow slot 0's release back to zero, not a slot frozen at the
    // switch-time duck.
    let (ducked, released) = published_around_the_link_return([true, true], [false, false]);
    close(f64::from(ducked), 12.0);
    assert!(
        released.abs() < 1e-6,
        "the reading kept a frozen slot's duck: {released}"
    );
}

#[test]
fn the_linked_reading_ignores_another_channels_stale_duck() {
    // Only the right channel sat loud while unlinked, so slot 0 stayed at
    // unity while slot 1 ducked: the pre-switch reading proves the unlinked
    // publish takes the per-slot maximum, and once linked the reading is
    // slot 0's released value, not the stale duck slot 1 carried into the
    // link.
    let (ducked, released) = published_around_the_link_return([false, true], [false, false]);
    close(f64::from(ducked), 12.0);
    assert!(
        released.abs() < 1e-6,
        "the reading kept a stale slot's duck: {released}"
    );
}

/// Renders one loud 4-frame block through a paired limiter and returns the
/// effective source the real signal bus delivered (design 27, S3a-7a smoke:
/// the default kernel observes Internal; a wired feed under a forced
/// external observes External).
fn paired_source_reading(settings: LimiterSettings, feed: Option<f64>) -> EffectiveSource {
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let reduction_topic = bus
        .register_latest_value("limiter/smoke/reduction", 0.0_f32)
        .unwrap();
    let source_topic = bus
        .register_latest_value("limiter/smoke/source", EffectiveSource::Internal)
        .unwrap();
    let (control, mut host) = bus.create_host(2).unwrap();
    let key = control.new_binding().unwrap();
    let reduction = control.prepare(&reduction_topic, key).unwrap();
    let source = control.prepare(&source_topic, key).unwrap();
    let update = control
        .prepare_update(&[reduction.erase(), source.erase()])
        .unwrap();
    let op = update.op_bindings(key).unwrap();
    drop(host.activate(update).unwrap());
    let mut limiter = Limiter::with_signals(
        2,
        DynamicsPublishers {
            reduction,
            effective_source: source,
        },
    );
    // The paired binding list carries both topics, reduction first.
    assert_eq!(RtProcessor::<f64>::signal_bindings(&limiter).len(), 2);
    let frames = 4;
    let mut layouts = vec![
        BufferSlotLayout {
            channels: 2,
            capacity_frames: frames,
        },
        BufferSlotLayout {
            channels: 2,
            capacity_frames: frames,
        },
    ];
    if feed.is_some() {
        layouts.push(BufferSlotLayout {
            channels: 1,
            capacity_frames: frames,
        });
    }
    let mut arena = BufferArena::<f64>::new(&layouts, 4096).unwrap();
    let input = arena.slot(0).unwrap();
    let seed = arena
        .prepare_io(&[PortAccess::Write {
            port: 0,
            slot: input,
        }])
        .unwrap();
    arena
        .with_io(&seed, 0..frames, |io| {
            let ProcessIo::Separate { mut outputs, .. } = io else {
                panic!("expected separate IO")
            };
            for channel in outputs.get_mut(0).unwrap().channels_mut() {
                channel.fill(1.0);
            }
        })
        .unwrap();
    let mut ports = vec![
        PortAccess::Read {
            port: 0,
            slot: input,
        },
        PortAccess::Write {
            port: 0,
            slot: arena.slot(1).unwrap(),
        },
    ];
    if let Some(level) = feed {
        let feed_slot = arena.slot(2).unwrap();
        let seed = arena
            .prepare_io(&[PortAccess::Write {
                port: 0,
                slot: feed_slot,
            }])
            .unwrap();
        arena
            .with_io(&seed, 0..frames, |io| {
                let ProcessIo::Separate { mut outputs, .. } = io else {
                    panic!("expected separate IO")
                };
                outputs.get_mut(0).unwrap().channel_mut(0).fill(level);
            })
            .unwrap();
        ports.push(PortAccess::Read {
            port: 1,
            slot: feed_slot,
        });
    }
    let io = arena.prepare_io(&ports).unwrap();
    let (_, parameters) = parameter_channel(
        Limiter::parameters(PROCESSOR, settings).to_vec(),
        1,
        1,
        16,
        16,
    )
    .unwrap();
    let bindings = parameters.bindings(PROCESSOR);
    RtProcessor::<f64>::validate_io(&limiter, &io).unwrap();
    RtProcessor::<f64>::validate_parameters(&limiter, parameters.view(&bindings)).unwrap();
    let mut source_reader = bus.subscribe(&source_topic, Default::default()).unwrap();
    host.begin_block();
    let ctx = ProcessContext {
        timeline_epoch: 1,
        timeline_start: 0,
        frames,
        processing_sr: 1000.0,
    };
    arena
        .with_io(&io, 0..frames, |io| {
            limiter.process(&ctx, io, parameters.view(&bindings), host.scope(&op).into())
        })
        .unwrap();
    crate::test_support::pump(&mut bus);
    source_reader.read_latest().unwrap().value
}

#[test]
fn the_paired_effective_source_signal_reports_the_observed_source() {
    // Default kernel: Auto with no feed detects internally.
    assert_eq!(
        paired_source_reading(LimiterSettings::default(), None),
        EffectiveSource::Internal
    );
    // Forced external with a wired feed observes the feed. A red pair here
    // means the limiter's publish read something other than the conditioner's
    // remembered observation.
    let forced = LimiterSettings {
        sidechain: SidechainSettings {
            source: SidechainSource::External,
            ..SidechainSettings::default()
        },
        ..LimiterSettings::default()
    };
    assert_eq!(
        paired_source_reading(forced, Some(1.0)),
        EffectiveSource::External
    );
}
