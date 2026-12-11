//! Gate sidechain tests (design 27, S3a-5a/5b/5c). The contract half pins the
//! schema, the settings backfill, the IO admission matrix and the serde
//! compatibility surface; the frame-loop half drives the hard-gate detector
//! through a wired feed (link blend, filters, source selection, audition,
//! link switching, published reading) while the golden regression proves the
//! default parameter path is unchanged. The expander half (S3a-5c, R-cv)
//! pins the continuous paths: ratio scaling, the range floor, the shared
//! knee curve continuous through the threshold, the hold freeze at the
//! curve's threshold value, the duck mirror with its swapped time constants,
//! mid-run duck switching and the per-frame dispatch that resumes the hard
//! gate exactly.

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
fn resolve_with(overrides: &[(ParameterId, ParamValue)]) -> GateSettings {
    Gate::resolve_settings(GateSettings::default(), |id, fallback| {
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
    RtProcessor::<f64>::validate_parameters(&Gate::new(2), runtime.view(&bindings))
}

fn default_schema() -> Vec<ParamSpec> {
    Gate::parameters(PROCESSOR, GateSettings::default()).to_vec()
}

fn schema_index(specs: &[ParamSpec], id: ParameterId) -> usize {
    specs
        .iter()
        .position(|spec| spec.key.parameter == id)
        .unwrap_or_else(|| panic!("schema is missing parameter {id:?}"))
}

#[test]
fn parameter_table_publishes_the_float_schema_plus_the_expander_and_sidechain_ids() {
    let specs = default_schema();
    assert_eq!(specs.len(), 15);
    // The table stays indexable by parameter id: order is the contract.
    for (index, spec) in specs.iter().enumerate() {
        assert_eq!(spec.key.processor, PROCESSOR);
        assert_eq!(spec.key.parameter, ParameterId(index as u32));
    }
    assert_eq!(Gate::RATIO, ParameterId(5));
    assert_eq!(Gate::KNEE, ParameterId(6));
    assert_eq!(Gate::DUCK, ParameterId(7));
    assert_eq!(Gate::SC_SOURCE, ParameterId(8));
    assert_eq!(Gate::SC_AUDITION, ParameterId(9));
    assert_eq!(Gate::SC_HPF_ENABLED, ParameterId(10));
    assert_eq!(Gate::SC_HPF_FREQ, ParameterId(11));
    assert_eq!(Gate::SC_LPF_ENABLED, ParameterId(12));
    assert_eq!(Gate::SC_LPF_FREQ, ParameterId(13));
    assert_eq!(Gate::SC_LINK, ParameterId(14));
    // IDs 0–4: the float domains and initials are unchanged.
    let floats = [
        (
            ParamDomain::Float {
                min: -120.0,
                max: 0.0,
            },
            -40.0,
        ), // threshold
        (
            ParamDomain::Float {
                min: 0.0,
                max: 5_000.0,
            },
            1.0,
        ), // attack
        (
            ParamDomain::Float {
                min: 0.0,
                max: 5_000.0,
            },
            100.0,
        ), // release
        (
            ParamDomain::Float {
                min: 0.0,
                max: 5_000.0,
            },
            10.0,
        ), // hold
        (
            ParamDomain::Float {
                min: -120.0,
                max: 0.0,
            },
            -80.0,
        ), // range
    ];
    for (index, (domain, initial)) in floats.iter().enumerate() {
        assert_eq!(specs[index].domain, *domain, "domain of parameter {index}");
        assert_eq!(
            specs[index].initial,
            ParamValue::Float(*initial),
            "initial of parameter {index}"
        );
    }
    // IDs 5–14: the expander switch and sidechain schema of the total spec,
    // kind by kind.
    let extended = [
        (
            ParamDomain::Float {
                min: 1.0,
                max: 100.0,
            },
            ParamValue::Float(100.0),
        ), // ratio: the hard gate
        (
            ParamDomain::Float {
                min: 0.0,
                max: 60.0,
            },
            ParamValue::Float(0.0),
        ), // knee: hard
        (ParamDomain::Bool, ParamValue::Bool(false)), // duck
        (ParamDomain::Int { min: 0, max: 2 }, ParamValue::Int(0)), // source: Auto
        (ParamDomain::Bool, ParamValue::Bool(false)), // audition
        (ParamDomain::Bool, ParamValue::Bool(false)), // HPF enabled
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
    for (offset, (domain, initial)) in extended.iter().enumerate() {
        let spec = &specs[5 + offset];
        assert_eq!(spec.domain, *domain, "domain of parameter {}", 5 + offset);
        assert_eq!(
            spec.initial,
            *initial,
            "initial of parameter {}",
            5 + offset
        );
    }
    // The new initials ride the settings, not fixed constants.
    let requested = SidechainSettings {
        source: SidechainSource::External,
        audition: true,
        hpf_enabled: true,
        hpf_freq_hz: 500.0,
        lpf_enabled: true,
        lpf_freq_hz: 8_000.0,
        stereo_link: 0.25,
    };
    let specs = Gate::parameters(
        PROCESSOR,
        GateSettings {
            ratio: 2.0,
            knee_db: 12.0,
            duck: true,
            sidechain: requested,
            ..GateSettings::default()
        },
    );
    assert_eq!(specs[5].initial, ParamValue::Float(2.0));
    assert_eq!(specs[6].initial, ParamValue::Float(12.0));
    assert_eq!(specs[7].initial, ParamValue::Bool(true));
    assert_eq!(specs[8].initial, ParamValue::Int(2));
    assert_eq!(specs[9].initial, ParamValue::Bool(true));
    assert_eq!(specs[10].initial, ParamValue::Bool(true));
    assert_eq!(specs[11].initial, ParamValue::Float(500.0));
    assert_eq!(specs[12].initial, ParamValue::Bool(true));
    assert_eq!(specs[13].initial, ParamValue::Float(8_000.0));
    assert_eq!(specs[14].initial, ParamValue::Float(0.25));
}

#[test]
fn resolve_settings_backfills_every_new_parameter_by_id() {
    // Ratio and knee decode as plain floats, the duck switch as a bool.
    let resolved = resolve_with(&[
        (Gate::RATIO, ParamValue::Float(2.0)),
        (Gate::KNEE, ParamValue::Float(12.0)),
        (Gate::DUCK, ParamValue::Bool(true)),
    ]);
    assert_eq!(resolved.ratio, 2.0);
    assert_eq!(resolved.knee_db, 12.0);
    assert!(resolved.duck);
    // Int decoding through the source mapping, including the out-of-domain
    // fallback to Auto that a corrupt control value takes.
    assert_eq!(
        resolve_with(&[(Gate::SC_SOURCE, ParamValue::Int(0))])
            .sidechain
            .source,
        SidechainSource::Auto
    );
    assert_eq!(
        resolve_with(&[(Gate::SC_SOURCE, ParamValue::Int(1))])
            .sidechain
            .source,
        SidechainSource::Internal
    );
    assert_eq!(
        resolve_with(&[(Gate::SC_SOURCE, ParamValue::Int(2))])
            .sidechain
            .source,
        SidechainSource::External
    );
    assert_eq!(
        resolve_with(&[(Gate::SC_SOURCE, ParamValue::Int(7))])
            .sidechain
            .source,
        SidechainSource::Auto
    );
    // The Bool switches and the Float frequencies/link backfill by id too.
    let resolved = resolve_with(&[
        (Gate::SC_AUDITION, ParamValue::Bool(true)),
        (Gate::SC_HPF_ENABLED, ParamValue::Bool(true)),
        (Gate::SC_HPF_FREQ, ParamValue::Float(500.0)),
        (Gate::SC_LPF_ENABLED, ParamValue::Bool(true)),
        (Gate::SC_LPF_FREQ, ParamValue::Float(8_000.0)),
        (Gate::SC_LINK, ParamValue::Float(0.25)),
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
    // Untouched ids keep the settings fallback.
    let resolved = resolve_with(&[(Gate::THRESHOLD, ParamValue::Float(-18.0))]);
    assert_eq!(resolved.threshold_db, -18.0);
    assert_eq!(resolved.attack_ms, 1.0);
    assert_eq!(resolved.release_ms, 100.0);
    assert_eq!(resolved.hold_ms, 10.0);
    assert_eq!(resolved.range_db, -80.0);
    assert_eq!(resolved.ratio, 100.0);
    assert_eq!(resolved.knee_db, 0.0);
    assert!(!resolved.duck);
    assert_eq!(resolved.sidechain, SidechainSettings::default());
}

#[test]
fn validate_parameters_rejects_broken_expander_and_sidechain_schemas() {
    // The default table passes.
    assert_eq!(validate_schema(default_schema()), Ok(()));

    // Missing any of the new ids is a MissingParameter like the floats.
    for id in [
        Gate::RATIO,
        Gate::KNEE,
        Gate::DUCK,
        Gate::SC_SOURCE,
        Gate::SC_AUDITION,
        Gate::SC_HPF_ENABLED,
        Gate::SC_HPF_FREQ,
        Gate::SC_LPF_ENABLED,
        Gate::SC_LPF_FREQ,
        Gate::SC_LINK,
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
    let index = schema_index(&specs, Gate::DUCK);
    specs[index].domain = ParamDomain::Float { min: 0.0, max: 1.0 };
    specs[index].initial = ParamValue::Float(0.0);
    assert_eq!(
        validate_schema(specs),
        Err(ProcessorError::MissingParameter),
        "Bool parameter with a Float domain"
    );

    // So is the Int source bound as a Float.
    let mut specs = default_schema();
    let index = schema_index(&specs, Gate::SC_SOURCE);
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
        let index = schema_index(&specs, Gate::SC_SOURCE);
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
    let index = schema_index(&specs, Gate::SC_AUDITION);
    specs[index].domain = ParamDomain::Int { min: 0, max: 1 };
    specs[index].initial = ParamValue::Int(0);
    assert_eq!(
        validate_schema(specs),
        Err(ProcessorError::InvalidParameterDomain),
        "Bool parameter with an Int domain"
    );

    // The ratio domain must stay inside { 1..=100 } on both sides, and the
    // initial matches each replacement domain so the channel is not what
    // rejects these tables.
    let mut specs = default_schema();
    let index = schema_index(&specs, Gate::RATIO);
    specs[index].domain = ParamDomain::Float {
        min: 1.0,
        max: 200.0,
    };
    assert_eq!(
        validate_schema(specs),
        Err(ProcessorError::InvalidParameterDomain),
        "ratio domain above 100"
    );
    let mut specs = default_schema();
    let index = schema_index(&specs, Gate::RATIO);
    specs[index].domain = ParamDomain::Float {
        min: 0.0,
        max: 100.0,
    };
    specs[index].initial = ParamValue::Float(0.0);
    assert_eq!(
        validate_schema(specs),
        Err(ProcessorError::InvalidParameterDomain),
        "ratio domain below 1"
    );
    // Same for the knee width inside { 0..=60 }.
    let mut specs = default_schema();
    let index = schema_index(&specs, Gate::KNEE);
    specs[index].domain = ParamDomain::Float {
        min: 0.0,
        max: 80.0,
    };
    assert_eq!(
        validate_schema(specs),
        Err(ProcessorError::InvalidParameterDomain),
        "knee domain above 60"
    );
    let mut specs = default_schema();
    let index = schema_index(&specs, Gate::KNEE);
    specs[index].domain = ParamDomain::Float {
        min: -10.0,
        max: 60.0,
    };
    assert_eq!(
        validate_schema(specs),
        Err(ProcessorError::InvalidParameterDomain),
        "knee domain below 0"
    );

    // A frequency domain reaching outside 20..=20_000 is rejected on either
    // side, and the link domain must stay inside 0..=1.
    let mut specs = default_schema();
    let index = schema_index(&specs, Gate::SC_HPF_FREQ);
    specs[index].domain = ParamDomain::Float {
        min: 0.0,
        max: 24_000.0,
    };
    assert_eq!(
        validate_schema(specs),
        Err(ProcessorError::InvalidParameterDomain),
        "HPF domain above 20 kHz"
    );
    let mut specs = default_schema();
    let index = schema_index(&specs, Gate::SC_LPF_FREQ);
    specs[index].domain = ParamDomain::Float {
        min: 10.0,
        max: 20_000.0,
    };
    assert_eq!(
        validate_schema(specs),
        Err(ProcessorError::InvalidParameterDomain),
        "LPF domain below 20 Hz"
    );
    let mut specs = default_schema();
    let index = schema_index(&specs, Gate::SC_LINK);
    specs[index].domain = ParamDomain::Float { min: 0.0, max: 2.0 };
    assert_eq!(
        validate_schema(specs),
        Err(ProcessorError::InvalidParameterDomain),
        "link domain above 1"
    );
    // The mirror cell: a link domain reaching below the supported 0..=1.
    let mut specs = default_schema();
    let index = schema_index(&specs, Gate::SC_LINK);
    specs[index].domain = ParamDomain::Float {
        min: -1.0,
        max: 1.0,
    };
    assert_eq!(
        validate_schema(specs),
        Err(ProcessorError::InvalidParameterDomain),
        "link domain below 0"
    );

    // Degenerate float domains — `min > max` or non-finite endpoints — are
    // refused by the parameter channel itself: `accepts` demands a finite,
    // ordered range for ANY initial, so the kernel's identical guard is
    // masked one layer earlier on the live path and these cells pin the
    // channel rejection.
    for (id, domain, label) in [
        (
            Gate::RATIO,
            ParamDomain::Float { min: 2.0, max: 1.0 },
            "ratio min above max",
        ),
        (
            Gate::KNEE,
            ParamDomain::Float {
                min: f64::NAN,
                max: 60.0,
            },
            "knee NaN min",
        ),
        (
            Gate::SC_HPF_FREQ,
            ParamDomain::Float {
                min: 500.0,
                max: 100.0,
            },
            "HPF min above max",
        ),
        (
            Gate::SC_LINK,
            ParamDomain::Float {
                min: 0.0,
                max: f64::INFINITY,
            },
            "link infinite max",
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
            RtProcessor::<f64>::validate_io(&Gate::new(4), &io),
            Ok(()),
            "feed width {feed_width}"
        );
    }
    // Two inputs without a bound port 1 are a numbering gap — the shape the
    // arena cannot build for a zero-width feed (slots are at least mono), so
    // it stands in for that cell of the contract matrix.
    let io = prepared_io(4, &[(2, 1)]);
    assert_eq!(
        RtProcessor::<f64>::validate_io(&Gate::new(4), &io),
        Err(ProcessorError::InvalidIo),
        "unbound port 1 under two inputs"
    );
    // A third input port is rejected.
    let io = prepared_io(4, &[(1, 1), (2, 1)]);
    assert_eq!(
        RtProcessor::<f64>::validate_io(&Gate::new(4), &io),
        Err(ProcessorError::InvalidIo),
        "port 2 present"
    );
    // The main width may not exceed the budget prepared at construction, and
    // the exact budget passes.
    let io = prepared_io(4, &[(1, 1)]);
    assert_eq!(
        RtProcessor::<f64>::validate_io(&Gate::new(2), &io),
        Err(ProcessorError::InvalidIo),
        "main width above the budget"
    );
    assert_eq!(
        RtProcessor::<f64>::validate_io(&Gate::new(4), &io),
        Ok(()),
        "main width at the budget"
    );
    // No sidechain feed at all: port 0 alone, separate or in place.
    let io = prepared_io(2, &[]);
    assert_eq!(
        RtProcessor::<f64>::validate_io(&Gate::new(2), &io),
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
        RtProcessor::<f64>::validate_io(&Gate::new(2), &io),
        Ok(()),
        "main only, in place"
    );
}

#[test]
fn gate_declares_dynamic_sidechain_io() {
    assert!(RtProcessor::<f64>::supports_dynamic_sidechain_io(
        &Gate::new(2)
    ));
}

#[test]
fn settings_deserialization_defaults_the_expander_and_sidechain_and_rejects_unknown_keys() {
    use super::sidechain::wire::{self, Value};
    // A pre-expander settings map has none of the new keys; the container
    // default fills them, so old projects keep the frozen hard-gate behaviour.
    let settings = wire::from_fields::<GateSettings>(&[
        ("threshold_db", Value::Num(-12.0)),
        ("hold_ms", Value::Num(5.0)),
    ])
    .unwrap();
    assert_eq!(settings.threshold_db, -12.0);
    assert_eq!(settings.hold_ms, 5.0);
    assert_eq!(settings.attack_ms, 1.0);
    assert_eq!(settings.ratio, 100.0);
    assert_eq!(settings.knee_db, 0.0);
    assert!(!settings.duck);
    assert_eq!(settings.sidechain, SidechainSettings::default());
    // Unknown keys are still rejected. Only the error kind is pinned: serde's
    // wording may change across upgrades, so the assertion stays on is_err().
    let error = wire::from_fields::<GateSettings>(&[("bogus", Value::Bool(true))]);
    assert!(error.is_err());
}

// ---------------------------------------------------------------------------
// Frame loop (S3a-5b): the hard-gate detector conditioned by the sidechain
// front end.
// ---------------------------------------------------------------------------

/// The kernel-default hard-gate shape: instant attack/release/hold, so every
/// case reads its state off a single settled frame.
fn immediate() -> GateSettings {
    GateSettings {
        threshold_db: -12.0,
        attack_ms: 0.0,
        release_ms: 0.0,
        hold_ms: 0.0,
        ..GateSettings::default()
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

/// Renders the main input plus an optional sidechain feed through one gate.
/// `side` rides port 1 (`None` keeps the port unconnected, so an `Auto`
/// source detects internally); its outer slice is the feed's channel count
/// and may have any nonzero width. `events` are `(parameter, frame, value,
/// ramp_frames)` parameter switches at their absolute frame; a zero ramp
/// jumps instantly while a longer one interpolates, and the runtime is
/// segmented so a mid-chunk event splits the render there.
fn render<S: ProcessingSample>(
    settings: GateSettings,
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
        Gate::parameters(PROCESSOR, settings).to_vec(),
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
    let mut gate = Gate::new(channels);
    RtProcessor::<S>::validate_io(&gate, &io).unwrap();
    RtProcessor::<S>::validate_parameters(&gate, parameters.view(&bindings)).unwrap();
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
                    gate.process(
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
fn stereo_link_decides_between_per_channel_and_shared_detectors() {
    fn check<S: ProcessingSample>() {
        // Left loud (above the -12 dB threshold), right quiet but audible at
        // -26 dB: unlinked, each channel's own level drives its own gate, so
        // the left opens and the right closes on the range floor; linked, the
        // loud level opens both gates and the same quiet channel passes.
        let mixed = vec![vec![1.0], vec![db(-26.0)]];
        let input = seeded::<S>(&mixed);
        let unlinked = GateSettings {
            sidechain: SidechainSettings {
                stereo_link: 0.0,
                ..SidechainSettings::default()
            },
            ..immediate()
        };
        let output = render::<S>(unlinked, &mixed, None, &[1], false, &[], 48_000.0);
        // The loud channel must actually open (the matrix would be dead if
        // the detector never left the closed gain): unity gain is exact.
        assert_equal(&output[0], &input[0]);
        // The quiet channel closes on its own level: full range attenuation,
        // through the same rounding the kernel applies.
        let closed: Vec<f64> = input[1]
            .iter()
            .map(|&sample| S::from_f64(sample * db(-80.0)).to_f64())
            .collect();
        assert_equal(&output[1], &closed);
        // Linked, the loud channel's level serves every channel: both gates
        // open and both channels pass untouched.
        let output = render::<S>(immediate(), &mixed, None, &[1], false, &[], 48_000.0);
        assert_equal(&output[0], &input[0]);
        assert_equal(&output[1], &input[1]);
    }
    check::<f64>();
    check::<f32>();
}

#[test]
fn partial_link_opens_the_quiet_channel_with_the_loud_one() {
    fn check<S: ProcessingSample>() {
        // Left at full scale, right at -20 dB against the -12 dB threshold:
        // only the midpoint pins the blend. Link 0 leaves the quiet channel
        // on its own level (gate closed on the range floor), link 0.5 lifts
        // its peak to the blend db(-10), over the threshold, and link 1
        // lifts it to the loud full scale.
        let mixed = vec![vec![1.0; 4], vec![db(-20.0); 4]];
        let input = seeded::<S>(&mixed);
        let at_link = |link: f64| {
            render::<S>(
                GateSettings {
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
        // The loud channel's gate is open under every link: the matrix would
        // be dead if the detector never opened (unity gain is exact).
        for link in [0.0, 0.5, 1.0] {
            let output = at_link(link);
            assert_equal(&output[0], &input[0]);
        }
        // Unlinked, the quiet channel closes on its own level: full range
        // attenuation through the same rounding the kernel applies.
        let output = at_link(0.0);
        close(output[1][3], input[1][3] * db(-80.0));
        // Midpoint link blends the peaks geometrically:
        // sqrt(1.0 * db(-20)) = db(-10), over the -12 dB threshold, so the
        // quiet channel's own gate opens and it passes untouched.
        let output = at_link(0.5);
        assert_equal(&output[1], &input[1]);
        // Fully linked, the loud peak opens the quiet channel's gate too.
        let output = at_link(1.0);
        assert_equal(&output[1], &input[1]);
    }
    check::<f64>();
    check::<f32>();
}

#[test]
fn the_sidechain_hpf_removes_low_energy_before_detection() {
    fn check<S: ProcessingSample>() {
        const SR: f64 = 48_000.0;
        const FRAMES: usize = 1_300;
        // A 50 Hz sine through a 1 kHz HPF never reaches the -12 dB
        // threshold, so the gate stays closed: the output rides the range
        // floor. Frame 1200 is a sine peak, deep in the settled steady state.
        let sine: Vec<f64> = (0..FRAMES)
            .map(|frame| (std::f64::consts::TAU * 50.0 * frame as f64 / SR).sin())
            .collect();
        let input = vec![sine.clone()];
        let filtered = GateSettings {
            sidechain: SidechainSettings {
                hpf_enabled: true,
                hpf_freq_hz: 1_000.0,
                ..SidechainSettings::default()
            },
            ..immediate()
        };
        let removed = render::<S>(filtered, &input, None, &[FRAMES], false, &[], SR);
        close(removed[0][1_200], db(-80.0));
        // With the filter off the same peak opens the gate and the sample
        // passes at unity; the two runs are far apart at that frame.
        let passed = render::<S>(immediate(), &input, None, &[FRAMES], false, &[], SR);
        assert!(
            passed[0][1_200] > 0.99,
            "the unfiltered gate never opened: {}",
            passed[0][1_200]
        );
        assert!(
            (removed[0][1_200] - passed[0][1_200]).abs() > 0.5,
            "the HPF did not change the detector's view"
        );
    }
    check::<f64>();
    check::<f32>();
}

#[test]
fn the_detection_source_selects_between_main_and_feed() {
    fn check<S: ProcessingSample>() {
        // Forced external without a connected feed detects silence: even a
        // loud main input keeps the gate closed on the range floor.
        let loud = vec![vec![1.0; 4]];
        let forced = GateSettings {
            sidechain: SidechainSettings {
                source: SidechainSource::External,
                ..SidechainSettings::default()
            },
            ..immediate()
        };
        let output = render::<S>(forced, &loud, None, &[4], false, &[], 48_000.0);
        close(output[0][3], db(-80.0));
        // Auto follows a connected feed even when the main input is quiet:
        // the mono feed fans out to both detection channels and opens both
        // gates, so the quiet main passes at unity.
        let quiet = vec![vec![0.01; 4], vec![0.01; 4]];
        let stored = seeded::<S>(&quiet);
        let feed = vec![vec![1.0; 4]];
        let output = render::<S>(
            immediate(),
            &quiet,
            Some(feed.as_slice()),
            &[4],
            false,
            &[],
            48_000.0,
        );
        for (channel, input) in output.iter().zip(&stored) {
            assert_equal(channel, input);
        }
        // Forced internal ignores the same loud feed: the quiet main keeps
        // the gate closed on the range floor.
        let internal = GateSettings {
            sidechain: SidechainSettings {
                source: SidechainSource::Internal,
                ..SidechainSettings::default()
            },
            ..immediate()
        };
        let output = render::<S>(
            internal,
            &quiet,
            Some(feed.as_slice()),
            &[4],
            false,
            &[],
            48_000.0,
        );
        let closed: Vec<Vec<f64>> = stored
            .iter()
            .map(|channel| {
                channel
                    .iter()
                    .map(|&sample| S::from_f64(sample * db(-80.0)).to_f64())
                    .collect()
            })
            .collect();
        for (channel, expected) in output.iter().zip(&closed) {
            assert_equal(channel, expected);
        }
        // And an Auto-connected but silent feed keeps a loud main input
        // closed too: detection follows the feed, not the main input.
        let silent = vec![vec![0.0; 4]];
        let output = render::<S>(
            immediate(),
            &loud,
            Some(silent.as_slice()),
            &[4],
            false,
            &[],
            48_000.0,
        );
        close(output[0][3], db(-80.0));
    }
    check::<f64>();
    check::<f32>();
}

#[test]
fn audition_crossfades_toward_the_detector_and_back() {
    fn check<S: ProcessingSample>() {
        const SR: f64 = 48_000.0;
        const FRAMES: usize = 1_200;
        // Quiet main below threshold, loud mono feed: the gate is open, so
        // the plain path is the untouched quiet main, the detector signal is
        // the feed at 1.0, and the crossfade travels a known ~0.99-amplitude
        // interval with each moving frame advancing at most one linear step
        // of it.
        let main = vec![vec![0.01; FRAMES], vec![0.01; FRAMES]];
        let feed = vec![vec![1.0; FRAMES]];
        let events = [
            (Gate::SC_AUDITION, 2, ParamValue::Bool(true), 0),
            (Gate::SC_AUDITION, 600, ParamValue::Bool(false), 0),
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
        let bound = (1.0 / (0.005 * SR)) * (1.0 - 0.01);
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
        // reference (the quiet main) — an audition that never mixed in would
        // sit on the reference everywhere.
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
fn leaving_the_linked_path_carries_the_running_envelope() {
    fn check<S: ProcessingSample>() {
        // A 2 ms attack at 1 kHz makes slot 0's history visible. Both
        // channels sit at the same full-scale level, so dropping the link to
        // 0.5 leaves every per-channel peak at the linked value (the
        // geometric blend of two equal amplitudes is the amplitude) and the
        // envelopes must continue the attack curve exactly where it is.
        let settings = GateSettings {
            attack_ms: 2.0,
            ..immediate()
        };
        let loud = vec![vec![1.0; 8], vec![1.0; 8]];
        let events = [(Gate::SC_LINK, 4, ParamValue::Float(0.5), 0)];
        let switched = render::<S>(settings, &loud, None, &[4, 4], false, &events, 1_000.0);
        let linked = render::<S>(settings, &loud, None, &[4, 4], false, &[], 1_000.0);
        // Frames 0..4 share the linked run, and the first frame after the
        // switch matches staying linked bit for bit — a reset envelope would
        // restart the attack from silence.
        assert_equal(&switched[0][..4], &linked[0][..4]);
        assert_equal(&switched[0][4..], &linked[0][4..]);
        // Channel 1 is what pins the slot 0 → rest seed (R-ae): unseeded, its
        // envelope restarts from idle at the switch and forks off the linked
        // curve here.
        assert_equal(&switched[1][4..], &linked[1][4..]);
        // The continuation claim needs the envelope to actually be mid-ramp
        // at the switch: well above a fresh one-step start.
        let fresh = db(-80.0) + (1.0 - db(-80.0)) * (1.0 - (-1.0_f64 / 2.0).exp());
        assert!(
            switched[0][4] > fresh,
            "envelope was not mid-ramp at the switch: {}",
            switched[0][4]
        );
    }
    check::<f64>();
    check::<f32>();
}

#[test]
fn separate_and_in_place_transports_read_the_feed_identically() {
    fn check<S: ProcessingSample>() {
        // A quiet stereo main and a loud mono feed: only the feed can open
        // the gate, so each transport's output proves it read the feed, and
        // the two must agree exactly.
        let main = vec![vec![0.01; 4], vec![0.01; 4]];
        let stored = seeded::<S>(&main);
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
        for (channel, input) in separate.iter().zip(&stored) {
            assert_equal(channel, input);
        }
        for (actual, expected) in separate.iter().zip(&in_place) {
            assert_equal(actual, expected);
        }
    }
    check::<f64>();
    check::<f32>();
}

/// Renders the two-stage link scenario at f64 over 12 frames at 1 kHz: the
/// first six frames run fully unlinked with each channel loud (`true`) or
/// silent (`false`), the link returns to 1 at frame 6 and each channel takes
/// its `linked` loudness from there. Returns the published reading after the
/// unlinked block and after the linked one, observed through the real
/// reduction signal — the surface R-p governs.
fn published_around_the_link_return(unlinked: [bool; 2], linked: [bool; 2]) -> (f32, f32) {
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let topic = bus
        .register_latest_value("gate/sidechain/reduction", 0.0_f32)
        .unwrap();
    let (control, mut host) = bus.create_host(2).unwrap();
    let key = control.new_binding().unwrap();
    let publisher = control.prepare(&topic, key).unwrap();
    let update = control.prepare_update(&[publisher.erase()]).unwrap();
    let op = update.op_bindings(key).unwrap();
    drop(host.activate(update).unwrap());
    let settings = GateSettings {
        sidechain: SidechainSettings {
            stereo_link: 0.0,
            ..SidechainSettings::default()
        },
        ..immediate()
    };
    let (mut control, mut parameters) =
        parameter_channel(Gate::parameters(PROCESSOR, settings).to_vec(), 1, 1, 16, 16).unwrap();
    assert_eq!(
        control
            .submit(
                ParameterRequest {
                    request_id: 1,
                    plan_revision: 1,
                    timeline_epoch: 1,
                    target: ParameterKey {
                        processor: PROCESSOR,
                        parameter: Gate::SC_LINK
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
    let mut gate = Gate::with_signal(2, publisher);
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
            // Loud channels hold their gates open, silent ones close them;
            // the level switch lands on the same frame as the link switch.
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
    RtProcessor::<f64>::validate_io(&gate, &io).unwrap();
    RtProcessor::<f64>::validate_parameters(&gate, parameters.view(&bindings)).unwrap();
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
                gate.process(&ctx, io, parameters.view(&bindings), host.scope(&op).into())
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
fn the_linked_reading_follows_slot_0_through_a_both_channel_close() {
    // Both channels sit silent while unlinked, so every slot ends the
    // stretch closed: once the link returns and the signal comes back, the
    // reading must follow slot 0's opening back to zero, not a slot frozen
    // at the switch-time close.
    let (closed, opened) = published_around_the_link_return([false, false], [true, true]);
    close(f64::from(closed), 80.0);
    assert!(
        opened.abs() < 1e-6,
        "the reading kept a frozen slot's close: {opened}"
    );
}

#[test]
fn the_linked_reading_ignores_another_channels_stale_close() {
    // Only the right channel sat silent while unlinked, so slot 0 stayed
    // open: once linked, the reading is slot 0's value, not the stale close
    // slot 1 carried into the link.
    let (closed, opened) = published_around_the_link_return([true, false], [true, false]);
    close(f64::from(closed), 80.0);
    assert!(
        opened.abs() < 1e-6,
        "the reading kept a stale slot's close: {opened}"
    );
}

// ---------------------------------------------------------------------------
// Expander and duck frames (S3a-5c): the continuous paths beside the hard
// gate. Every steady-state expectation goes through the production knee
// function (`Compressor::target_reduction`, R-bc) so the expected values
// cannot drift from the kernel's.
// ---------------------------------------------------------------------------

/// Renders one constant probe level through the gate and asserts the steady
/// attenuation matches the shared knee curve. The output sits at
/// `level · db(-att)`, so the claim divides the render by the stored level
/// (the absolute samples shrink below `close`'s tolerance at large
/// attenuations).
fn probe<S: ProcessingSample>(settings: GateSettings, level: f64, ratio: f64, knee: f64) {
    let quiet = vec![vec![level; 4]];
    let stored = seeded::<S>(&quiet);
    let output = render::<S>(settings, &quiet, None, &[4], false, &[], 48_000.0);
    let att = Compressor::target_reduction(-12.0, 20.0 * level.log10(), ratio, knee);
    for &sample in &output[0] {
        close(sample / stored[0][0], db(-att));
    }
}

#[test]
fn expander_ratio_scales_the_closed_gain_and_ratio_100_returns_to_the_hard_gate() {
    fn check<S: ProcessingSample>() {
        // A constant detector 20 dB below the -12 dB threshold: closed with
        // ratio 2 halves the overshoot (10 dB), while ratio 100 with knee 0
        // dispatches to the hard gate and rides the full -80 dB range —
        // numerically today's kernel (golden proves the bit equality; this
        // cell pins the number so a kernel stuck on the formula's 0.99·below
        // lands 20 dB high here).
        let level = db(-32.0);
        let quiet = vec![vec![level; 4]];
        let stored = seeded::<S>(&quiet);
        let output = render::<S>(
            GateSettings {
                ratio: 2.0,
                ..immediate()
            },
            &quiet,
            None,
            &[4],
            false,
            &[],
            48_000.0,
        );
        let att = Compressor::target_reduction(-12.0, 20.0 * level.log10(), 2.0, 0.0);
        for &sample in &output[0] {
            close(sample / stored[0][0], db(-att));
        }
        let hard = render::<S>(immediate(), &quiet, None, &[4], false, &[], 48_000.0);
        for &sample in &hard[0] {
            close(sample / stored[0][0], db(-80.0));
        }
        assert!(
            (hard[0][0] - output[0][0]).abs() > 0.005,
            "ratio 100 did not leave the formula path: {} vs {}",
            hard[0][0],
            output[0][0]
        );
    }
    check::<f64>();
    check::<f32>();
}

#[test]
fn the_expander_never_attenuates_past_the_range_floor() {
    fn check<S: ProcessingSample>() {
        // 88 dB below the threshold the straight segment wants 44 dB; a
        // -30 dB range floor caps it, so the gain rides the floor and not
        // the slope (an uncapped kernel renders db(-44), 14 dB deeper).
        let level = db(-100.0);
        let quiet = vec![vec![level; 4]];
        let stored = seeded::<S>(&quiet);
        let capped = GateSettings {
            ratio: 2.0,
            range_db: -30.0,
            ..immediate()
        };
        let output = render::<S>(capped, &quiet, None, &[4], false, &[], 48_000.0);
        let att = Compressor::target_reduction(-12.0, 20.0 * level.log10(), 2.0, 0.0);
        assert!(
            att > 30.0,
            "the probe no longer reaches past the floor: {att}"
        );
        for &sample in &output[0] {
            close(sample / stored[0][0], db(-30.0));
        }
    }
    check::<f64>();
    check::<f32>();
}

#[test]
fn the_knee_curve_is_continuous_across_the_threshold() {
    fn check<S: ProcessingSample>() {
        // The shared curve is the target attenuation's sole source of truth
        // on both sides of the threshold (R-cv). Ratio 2, knee 20: zero past
        // the window's upper edge (+10 dB), the quadratic through the
        // threshold itself (slope·knee/8 = 1.25 dB) out to the lower edge,
        // the straight segment beyond. Six probes above (including the
        // threshold) and eight below all match the production function, and
        // that per-point match is what kills the former "0 dB while open"
        // clamp: unity sits 0.08–1.25 dB under every above-threshold
        // expectation. The adjacent-probe bound below judges only the
        // expectation itself — it pins the curve's no-step continuity across
        // the threshold and cannot fail against the kernel. knee 0 keeps
        // today's fold: unity at and above the threshold, the bare line
        // below.
        const ABOVE: [f64; 6] = [-10.0, -7.5, -5.0, -2.5, -1.0, 0.0];
        const BELOW: [f64; 8] = [1.0, 2.5, 5.0, 7.5, 9.9, 10.0, 15.0, 20.0];
        for &knee in &[20.0_f64, 0.0] {
            let mut previous: Option<(f64, f64)> = None;
            for &below in ABOVE.iter().chain(BELOW.iter()) {
                let level = db(-12.0 - below);
                let settings = GateSettings {
                    ratio: 2.0,
                    knee_db: knee,
                    ..immediate()
                };
                probe::<S>(settings, level, 2.0, knee);
                let att = Compressor::target_reduction(-12.0, 20.0 * level.log10(), 2.0, knee);
                if let Some((previous_below, previous_att)) = previous {
                    let spacing = below - previous_below;
                    assert!(
                        att >= previous_att - 1e-9,
                        "the curve folded back at {below} dB"
                    );
                    assert!(
                        att - previous_att <= 0.5 * spacing + 1e-9,
                        "the curve stepped {} dB across {spacing} dB of level",
                        att - previous_att
                    );
                }
                previous = Some((below, att));
            }
        }
        // The knee fattens the shallow end against the bare line and both
        // end on the same straight segment: at 5 dB down the knee-20 curve
        // carries 0.3125 dB more than the fold's 0 dB.
        let shallow =
            |knee| Compressor::target_reduction(-12.0, 20.0 * db(-7.0).log10(), 2.0, knee);
        assert!(
            shallow(20.0) > shallow(0.0) + 0.25,
            "knee 20 did not fatten the fold above the threshold"
        );
        // knee 0 at the threshold: the curve is 0 dB there, so the gate
        // passes — bit for bit where the seed can hold the threshold exactly
        // (an f32 seed narrows a hair to one side of it, where either
        // side's answer is legitimate and the bitwise claim does not exist).
        let threshold = db(-12.0);
        let quiet = vec![vec![threshold; 4]];
        let stored = seeded::<S>(&quiet);
        let settings = GateSettings {
            ratio: 2.0,
            knee_db: 0.0,
            ..immediate()
        };
        let output = render::<S>(settings, &quiet, None, &[4], false, &[], 48_000.0);
        if S::from_f64(threshold).to_f64() == threshold {
            assert_equal(&output[0], &stored[0]);
        } else {
            for &sample in &output[0] {
                close(sample / stored[0][0], 1.0);
            }
        }
    }
    check::<f64>();
    check::<f32>();
}

#[test]
fn the_hold_freezes_the_curve_at_the_threshold() {
    fn check<S: ProcessingSample>() {
        const SR: f64 = 1_000.0;
        // A level 5 dB above the threshold — inside knee 20's upper window —
        // opens the detector onto the curve's above-threshold shoulder
        // (0.3125 dB at ratio 2; unity for knee 0), then drops 8 dB under
        // the threshold and stays there past a 50 ms hold: the envelope
        // settles below the threshold and the target freezes at the curve's
        // threshold value — slope·knee/8 = 1.25 dB at knee 20, 0 dB at
        // knee 0 — until the hold expires and the curve resumes at the
        // resting level's value (the quadratic at 8 dB down ≈ 4.05 dB, its
        // straight line at knee 0). The former "attenuate only while closed"
        // clamp renders unity mid-hold at knee 20; a kernel that skips the
        // freeze renders the resting level's curve value there instead.
        let loud = db(-7.0);
        let mut burst = vec![loud; 30];
        burst.extend(vec![db(-20.0); 120]);
        let main = vec![burst];
        let stored = seeded::<S>(&main);
        for &knee in &[20.0_f64, 0.0] {
            let settings = GateSettings {
                ratio: 2.0,
                knee_db: knee,
                attack_ms: 0.0,
                release_ms: 2.0,
                hold_ms: 50.0,
                ..immediate()
            };
            let output = render::<S>(settings, &main, None, &[150], false, &[], SR);
            let loud_db = 20.0 * loud.log10();
            let resting_db = 20.0 * db(-20.0).log10();
            // Above-threshold steady state: the curve's shoulder, not unity.
            let shoulder = Compressor::target_reduction(-12.0, loud_db, 2.0, knee);
            close(output[0][10] / stored[0][10], db(-shoulder));
            // Mid-hold (the envelope crossed under around frame 31 and the
            // hold runs 50 frames): the frozen threshold value, not unity,
            // not the resting level's curve value.
            let frozen = Compressor::target_reduction(-12.0, -12.0, 2.0, knee);
            close(output[0][60] / stored[0][60], db(-frozen));
            // After the hold expires the curve resumes at the level.
            let resumed = Compressor::target_reduction(-12.0, resting_db, 2.0, knee);
            close(output[0][120] / stored[0][120], db(-resumed));
        }
    }
    check::<f64>();
    check::<f32>();
}

#[test]
fn the_duck_knee_mirrors_the_curve_through_the_threshold() {
    fn check<S: ProcessingSample>() {
        // Duck with knee 20 mirrors the same continuity: attenuation starts
        // inside knee/2 below the threshold (0.3125 dB at 5 dB down — a
        // cell the former `open` clamp rendered at unity), reaches
        // slope·knee/8 = 1.25 dB at the threshold itself, and rides the
        // quadratic and line above it.
        const PROBES: [f64; 5] = [5.0, 0.0, -5.0, -10.0, -15.0];
        for &below in PROBES.iter() {
            let level = db(-12.0 - below);
            let quiet = vec![vec![level; 4]];
            let stored = seeded::<S>(&quiet);
            let settings = GateSettings {
                ratio: 2.0,
                knee_db: 20.0,
                duck: true,
                ..immediate()
            };
            let output = render::<S>(settings, &quiet, None, &[4], false, &[], 48_000.0);
            let att = Compressor::target_reduction(20.0 * level.log10(), -12.0, 2.0, 20.0);
            for &sample in &output[0] {
                close(sample / stored[0][0], db(-att));
            }
        }
    }
    check::<f64>();
    check::<f32>();
}

#[test]
fn duck_mode_mirrors_the_gate_and_keeps_its_time_constants_straight() {
    fn check<S: ProcessingSample>() {
        const SR: f64 = 1_000.0;
        // The formula pin (R-ai): duck always attenuates by the shared curve,
        // even at ratio 100 / knee 0 — 0.99 of the 12 dB overshoot, not the
        // hard gate's range constant. With attack 0 the very first frame
        // already sits on that floor: a range-constant kernel lands 68 dB
        // lower and a kernel that drops on release barely moves.
        let loud = vec![vec![1.0; 4]];
        let settings = GateSettings {
            duck: true,
            attack_ms: 0.0,
            release_ms: 20.0,
            ..immediate()
        };
        let output = render::<S>(settings, &loud, None, &[4], false, &[], SR);
        let att = Compressor::target_reduction(0.0, -12.0, 100.0, 0.0);
        for &sample in &output[0] {
            close(sample, db(-att));
        }
        // First frame from unity: with a 2 ms attack the first loud frame
        // only leans toward the duck's target from the duck's unity seed — a
        // range-floor seed (the expander/hard-gate one) starts 60 dB lower,
        // and a kernel that did not mirror the open state would not
        // attenuate at all while the detector is open.
        let mut burst = vec![1.0_f64; 12];
        burst.extend(vec![0.01; 400]);
        let main = vec![burst];
        let stored = seeded::<S>(&main);
        let settings = GateSettings {
            duck: true,
            attack_ms: 2.0,
            release_ms: 20.0,
            ..immediate()
        };
        let output = render::<S>(settings, &main, None, &[412], false, &[], SR);
        assert!(
            output[0][0] > 0.85 && output[0][0] < 0.99,
            "first duck frame did not start from unity: {}",
            output[0][0]
        );
        assert!(
            output[0][10] < 0.55,
            "duck never attenuated while open: {}",
            output[0][10]
        );
        // The quiet tail sits below the threshold, so after its hold the
        // duck closes and the gain glides back to unity through release
        // (20 ms here, 400 frames of tail).
        assert!(
            (output[0][411] - stored[0][411]).abs() < 2e-6,
            "duck never released back to unity: {}",
            output[0][411]
        );
        // The direction pin with lopsided constants (R-ai): attack rides the
        // gain drop, release the recovery. Both ducks are open well before
        // frame 40, where the attack-0 duck has long landed on its floor and
        // the attack-100 one barely left unity. The tail then sits 40 dB
        // under the threshold — nonzero, so the recovery is visible in the
        // samples: there the release-0 duck snaps back to unity within a
        // frame (bit for bit), while the release-100 one is still climbing
        // at frame 319.
        let mut stretch = vec![1.0_f64; 120];
        stretch.extend(vec![0.01; 200]);
        let main = vec![stretch];
        let stored = seeded::<S>(&main);
        let fast_drop = GateSettings {
            duck: true,
            attack_ms: 0.0,
            release_ms: 100.0,
            ..immediate()
        };
        let slow_drop = GateSettings {
            duck: true,
            attack_ms: 100.0,
            release_ms: 0.0,
            ..immediate()
        };
        let fast = render::<S>(fast_drop, &main, None, &[320], false, &[], SR);
        let slow = render::<S>(slow_drop, &main, None, &[320], false, &[], SR);
        assert!(
            slow[0][40] - fast[0][40] > 0.2,
            "the gain drop did not ride attack: {} vs {}",
            slow[0][40],
            fast[0][40]
        );
        assert_equal(&slow[0][120..126], &stored[0][120..126]);
        assert!(
            stored[0][319] - fast[0][319] > 2e-4,
            "the recovery did not ride release: {}",
            fast[0][319]
        );
    }
    check::<f64>();
    check::<f32>();
}

#[test]
fn switching_duck_mid_run_keeps_the_gain_gliding() {
    // Duck from the start, then off and on again through the real parameter
    // channel. The loud input keeps the detector open throughout, so each
    // switch only re-targets the running gain and it must glide: every
    // adjacent pair stays within one 2 ms smoothing step, the off recovery
    // never dips back down, and the switch frames land mid-glide instead of
    // on either mode's first-frame seed (a re-seeded kernel snaps by more
    // than the bound or dips against the monotone stretch).
    fn check<S: ProcessingSample>() {
        let loud = vec![vec![1.0; 90]];
        let settings = GateSettings {
            duck: true,
            attack_ms: 2.0,
            release_ms: 2.0,
            range_db: -80.0,
            ..immediate()
        };
        let events = [
            (Gate::DUCK, 30, ParamValue::Bool(false), 0),
            (Gate::DUCK, 60, ParamValue::Bool(true), 0),
        ];
        let output = render::<S>(
            settings,
            &loud,
            None,
            &[30, 30, 30],
            false,
            &events,
            1_000.0,
        );
        for window in output[0].windows(2) {
            assert!(
                (window[1] - window[0]).abs() <= 0.45,
                "the duck switch clicked: {} -> {}",
                window[0],
                window[1]
            );
        }
        assert!(
            output[0][29] < 0.3,
            "duck never reached its floor: {}",
            output[0][29]
        );
        assert!(
            output[0][59] > 0.95,
            "duck-off never recovered: {}",
            output[0][59]
        );
        assert!(
            output[0][30] > 0.5,
            "duck-off reset to a seed: {}",
            output[0][30]
        );
        for pair in output[0][30..60].windows(2) {
            assert!(
                pair[1] >= pair[0] - 1e-9,
                "duck-off dipped mid-recovery: {} -> {}",
                pair[0],
                pair[1]
            );
        }
        assert!(
            output[0][60] > 0.5,
            "duck-on reset to a seed: {}",
            output[0][60]
        );
        assert!(
            output[0][89] < 0.3,
            "duck-on never re-dove: {}",
            output[0][89]
        );
    }
    check::<f64>();
    check::<f32>();
}

#[test]
fn returning_ratio_and_knee_to_the_hard_gate_resumes_it_exactly() {
    // R-cu: ratio and knee ride per-frame ramp samples, and a finished ramp
    // hands back its bare target — so pulling the ratio from 50 to 100 (and
    // the knee from 20 to 0) through the real parameter channel, ramped over
    // 4 frames, must return the steady attenuation to the -60 dB range
    // constant, not to the formula path (19.6 dB at ratio 50, 19.8 dB at
    // ratio 100 — 40 dB above the floor at 20 dB under the threshold).
    fn check<S: ProcessingSample>() {
        let level = db(-32.0);
        let quiet = vec![vec![level; 24]];
        let stored = seeded::<S>(&quiet);
        let base = GateSettings {
            ratio: 50.0,
            range_db: -60.0,
            ..immediate()
        };
        let events = [(Gate::RATIO, 8, ParamValue::Float(100.0), 4)];
        let output = render::<S>(base, &quiet, None, &[24], false, &events, 48_000.0);
        let formula = Compressor::target_reduction(-12.0, 20.0 * level.log10(), 50.0, 0.0);
        for &sample in output[0].iter().take(8) {
            close(sample / stored[0][0], db(-formula));
        }
        for &sample in output[0].iter().skip(20) {
            close(sample / stored[0][0], db(-60.0));
        }
        let base = GateSettings {
            knee_db: 20.0,
            range_db: -60.0,
            ..immediate()
        };
        let events = [(Gate::KNEE, 8, ParamValue::Float(0.0), 4)];
        let output = render::<S>(base, &quiet, None, &[24], false, &events, 48_000.0);
        let formula = Compressor::target_reduction(-12.0, 20.0 * level.log10(), 100.0, 20.0);
        for &sample in output[0].iter().take(8) {
            close(sample / stored[0][0], db(-formula));
        }
        for &sample in output[0].iter().skip(20) {
            close(sample / stored[0][0], db(-60.0));
        }
    }
    check::<f64>();
    check::<f32>();
}

#[test]
fn silence_stays_finite_on_both_continuous_paths() {
    // Exact silence must take the -inf level branch: log10(0) would feed the
    // knee curve an infinite overshoot and the knee's own inf-inf turns it
    // into NaN. The expander closes onto the range floor and the duck passes
    // at unity; both multiply plain zeros, so any NaN gain shows up here.
    fn check<S: ProcessingSample>() {
        let silence = vec![vec![0.0; 8]];
        for &duck in &[false, true] {
            let settings = GateSettings {
                ratio: 2.0,
                knee_db: 20.0,
                duck,
                ..immediate()
            };
            let output = render::<S>(settings, &silence, None, &[8], false, &[], 48_000.0);
            for &sample in &output[0] {
                assert!(sample == 0.0, "silence rendered as {sample}");
            }
        }
    }
    check::<f64>();
    check::<f32>();
}

#[test]
fn ratio_one_stays_unity_through_silence_and_signal() {
    // R-cw: ratio 1.0 has zero slope, so the curve must produce no
    // attenuation at any level, knee and mode included. Without the slope
    // guard, exact silence made gate mode's below infinite and the curve
    // returned 0·inf = NaN, which `min` folded onto the range floor: ratio 1
    // published 80 dB of attenuation for silence and parked the gain there.
    // The published reading is the observable that kills that — silence
    // multiplies any gain into an unobservable zero — while the bitwise
    // pass-through once the signal returns pins the gain at exactly 1.0
    // across the whole run.
    fn check(knee: f64) {
        let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
        let topic = bus
            .register_latest_value("gate/ratio-one/reduction", 0.0_f32)
            .unwrap();
        let (control, mut host) = bus.create_host(2).unwrap();
        let key = control.new_binding().unwrap();
        let publisher = control.prepare(&topic, key).unwrap();
        let update = control.prepare_update(&[publisher.erase()]).unwrap();
        let op = update.op_bindings(key).unwrap();
        drop(host.activate(update).unwrap());
        let settings = GateSettings {
            ratio: 1.0,
            knee_db: knee,
            ..immediate()
        };
        let (_control, mut parameters) =
            parameter_channel(Gate::parameters(PROCESSOR, settings).to_vec(), 1, 1, 16, 17)
                .unwrap();
        let bindings = parameters.bindings(PROCESSOR);
        let mut gate = Gate::with_signal(1, publisher);
        let mut arena = BufferArena::<f64>::new(
            &[
                BufferSlotLayout {
                    channels: 1,
                    capacity_frames: 16,
                },
                BufferSlotLayout {
                    channels: 1,
                    capacity_frames: 16,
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
            .with_io(&seed, 0..16, |io| {
                let ProcessIo::Separate { mut outputs, .. } = io else {
                    panic!("expected separate IO")
                };
                let mut block = outputs.get_mut(0).unwrap();
                let channel = block.channel_mut(0);
                channel[..8].fill(0.0);
                channel[8..].fill(1.0);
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
        RtProcessor::<f64>::validate_io(&gate, &io).unwrap();
        RtProcessor::<f64>::validate_parameters(&gate, parameters.view(&bindings)).unwrap();
        // Subscribed before the first begin_block, so both blocks publish.
        let mut subscriber = bus.subscribe(&topic, Default::default()).unwrap();
        let mut start = 0;
        for count in [8, 8] {
            host.begin_block();
            let ctx = ProcessContext {
                timeline_start: start as u64,
                frames: count,
                processing_sr: 48_000.0,
                ..CONTEXT
            };
            arena
                .with_io(&io, start..start + count, |io| {
                    gate.process(&ctx, io, parameters.view(&bindings), host.scope(&op).into())
                })
                .unwrap();
            parameters.advance(count);
            start += count;
            crate::test_support::pump(&mut bus);
            let reading = subscriber
                .read_latest()
                .map(|reading| reading.value)
                .expect("the reduction published every block");
            // Both blocks sit at unity gain: the silent one through the
            // slope guard, the loud one through the curve's above-window
            // zero.
            close(f64::from(reading), 0.0);
        }
        // The gain sat at exactly 1.0 through the silence, so the signal's
        // pass-through is bit for bit.
        let read = arena
            .prepare_io(&[PortAccess::Read {
                port: 0,
                slot: output,
            }])
            .unwrap();
        arena
            .with_io(&read, 8..16, |io| {
                let ProcessIo::ReadOnly { inputs } = io else {
                    panic!("expected read-only IO")
                };
                let channel: Vec<f64> = inputs
                    .get(0)
                    .unwrap()
                    .channels()
                    .next()
                    .unwrap()
                    .iter()
                    .map(|sample| sample.to_f64())
                    .collect();
                assert_equal(&channel, &[1.0; 8]);
            })
            .unwrap();
    }
    check(0.0);
    check(20.0);
}

/// Renders one loud 4-frame block through a paired gate and returns the
/// effective source the real signal bus delivered (design 27, S3a-7a smoke:
/// the default kernel observes Internal; a wired feed under a forced
/// external observes External).
fn paired_source_reading(settings: GateSettings, feed: Option<f64>) -> EffectiveSource {
    let mut bus = moiren_signal::Bus::new(Default::default()).unwrap();
    let reduction_topic = bus
        .register_latest_value("gate/smoke/reduction", 0.0_f32)
        .unwrap();
    let source_topic = bus
        .register_latest_value("gate/smoke/source", EffectiveSource::Internal)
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
    let mut gate = Gate::with_signals(
        2,
        DynamicsPublishers {
            reduction,
            effective_source: source,
        },
    );
    // The paired binding list carries both topics, reduction first.
    assert_eq!(RtProcessor::<f64>::signal_bindings(&gate).len(), 2);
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
    let (_, parameters) =
        parameter_channel(Gate::parameters(PROCESSOR, settings).to_vec(), 1, 1, 16, 16).unwrap();
    let bindings = parameters.bindings(PROCESSOR);
    RtProcessor::<f64>::validate_io(&gate, &io).unwrap();
    RtProcessor::<f64>::validate_parameters(&gate, parameters.view(&bindings)).unwrap();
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
            gate.process(&ctx, io, parameters.view(&bindings), host.scope(&op).into())
        })
        .unwrap();
    crate::test_support::pump(&mut bus);
    source_reader.read_latest().unwrap().value
}

#[test]
fn the_paired_effective_source_signal_reports_the_observed_source() {
    // Default kernel: Auto with no feed detects internally.
    assert_eq!(
        paired_source_reading(GateSettings::default(), None),
        EffectiveSource::Internal
    );
    // Forced external with a wired feed observes the feed. A red pair here
    // means the gate's publish read something other than the conditioner's
    // remembered observation.
    let forced = GateSettings {
        sidechain: SidechainSettings {
            source: SidechainSource::External,
            ..SidechainSettings::default()
        },
        ..GateSettings::default()
    };
    assert_eq!(
        paired_source_reading(forced, Some(1.0)),
        EffectiveSource::External
    );
}
