//! Gate sidechain tests (design 27, S3a-5a/5b). The contract half pins the
//! schema, the settings backfill, the IO admission matrix and the serde
//! compatibility surface; the frame-loop half drives the hard-gate detector
//! through a wired feed (link blend, filters, source selection, audition,
//! link switching, published reading) while the golden regression proves the
//! default parameter path is unchanged. The expander path (ratio, knee, duck)
//! stays unwired here and arrives with S3a-5c.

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
/// and may have any nonzero width. `events` are instant (`ramp_frames = 0`)
/// parameter switches at their absolute frame; the runtime is segmented so a
/// mid-chunk event splits the render there.
fn render<S: ProcessingSample>(
    settings: GateSettings,
    main: &[Vec<f64>],
    side: Option<&[Vec<f64>]>,
    chunks: &[usize],
    in_place: bool,
    events: &[(ParameterId, u64, ParamValue)],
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
    for (index, &(parameter, at, value)) in events.iter().enumerate() {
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
                        ramp_frames: 0,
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
            (Gate::SC_AUDITION, 2, ParamValue::Bool(true)),
            (Gate::SC_AUDITION, 600, ParamValue::Bool(false)),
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
        let events = [(Gate::SC_LINK, 4, ParamValue::Float(0.5))];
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
