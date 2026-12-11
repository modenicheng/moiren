//! Limiter sidechain tests (design 27, S3a-6a). This slice is the contract
//! half only: the schema, the settings backfill, the IO admission matrix and
//! the serde compatibility surface. The frame loop is untouched here — the
//! conditioner wiring is S3a-6b — so the behavioural acceptance is the golden
//! regression proving the default parameter path is unchanged.

use super::*;
use crate::{buffer::PreparedIo, control::ControlError};
use moiren_core::protocol::ParameterId;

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
