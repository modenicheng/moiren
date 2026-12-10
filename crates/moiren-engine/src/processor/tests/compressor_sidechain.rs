//! Compressor sidechain parameter and IO contract (design 27, S3a-4a). The
//! frame loop is untouched here — these tests pin the schema, the settings
//! backfill, the IO admission matrix and the serde compatibility surface
//! while the golden regression proves the audio is unchanged.

use super::*;
use crate::buffer::PreparedIo;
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
fn resolve_with(overrides: &[(ParameterId, ParamValue)]) -> CompressorSettings {
    Compressor::resolve_settings(CompressorSettings::default(), |id, fallback| {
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
    RtProcessor::<f64>::validate_parameters(&Compressor::new(2), runtime.view(&bindings))
}

fn default_schema() -> Vec<ParamSpec> {
    Compressor::parameters(PROCESSOR, CompressorSettings::default()).to_vec()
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
    assert_eq!(specs.len(), 17);
    // The table stays indexable by parameter id: order is the contract.
    for (index, spec) in specs.iter().enumerate() {
        assert_eq!(spec.key.processor, PROCESSOR);
        assert_eq!(spec.key.parameter, ParameterId(index as u32));
    }
    assert_eq!(Compressor::SC_SOURCE, ParameterId(10));
    assert_eq!(Compressor::SC_AUDITION, ParameterId(11));
    assert_eq!(Compressor::SC_HPF_ENABLED, ParameterId(12));
    assert_eq!(Compressor::SC_HPF_FREQ, ParameterId(13));
    assert_eq!(Compressor::SC_LPF_ENABLED, ParameterId(14));
    assert_eq!(Compressor::SC_LPF_FREQ, ParameterId(15));
    assert_eq!(Compressor::SC_LINK, ParameterId(16));
    // IDs 0–9: the float domains and initials are unchanged.
    let floats = [
        (
            ParamDomain::Float {
                min: -60.0,
                max: 60.0,
            },
            0.0,
        ), // input gain
        (
            ParamDomain::Float {
                min: -120.0,
                max: 24.0,
            },
            -18.0,
        ), // threshold
        (
            ParamDomain::Float {
                min: 1.0,
                max: 100.0,
            },
            4.0,
        ), // ratio
        (
            ParamDomain::Float {
                min: 0.0,
                max: 60_000.0,
            },
            10.0,
        ), // attack
        (
            ParamDomain::Float {
                min: 0.0,
                max: 60_000.0,
            },
            100.0,
        ), // release
        (
            ParamDomain::Float {
                min: 0.0,
                max: 60_000.0,
            },
            0.0,
        ), // hold
        (
            ParamDomain::Float {
                min: 0.0,
                max: 60.0,
            },
            6.0,
        ), // knee
        (
            ParamDomain::Float {
                min: -60.0,
                max: 60.0,
            },
            0.0,
        ), // makeup gain
        (
            ParamDomain::Float {
                min: -60.0,
                max: 60.0,
            },
            0.0,
        ), // output gain
        (ParamDomain::Float { min: 0.0, max: 1.0 }, 1.0), // mix
    ];
    for (index, (domain, initial)) in floats.iter().enumerate() {
        assert_eq!(specs[index].domain, *domain, "domain of parameter {index}");
        assert_eq!(
            specs[index].initial,
            ParamValue::Float(*initial),
            "initial of parameter {index}"
        );
    }
    // IDs 10–16: the sidechain schema of the total spec, kind by kind.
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
        let spec = &specs[10 + offset];
        assert_eq!(spec.domain, *domain, "domain of parameter {}", 10 + offset);
        assert_eq!(
            spec.initial,
            *initial,
            "initial of parameter {}",
            10 + offset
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
    let specs = Compressor::parameters(
        PROCESSOR,
        CompressorSettings {
            sidechain: requested,
            ..CompressorSettings::default()
        },
    );
    assert_eq!(specs[10].initial, ParamValue::Int(2));
    assert_eq!(specs[11].initial, ParamValue::Bool(true));
    assert_eq!(specs[12].initial, ParamValue::Bool(true));
    assert_eq!(specs[13].initial, ParamValue::Float(500.0));
    assert_eq!(specs[14].initial, ParamValue::Bool(true));
    assert_eq!(specs[15].initial, ParamValue::Float(8_000.0));
    assert_eq!(specs[16].initial, ParamValue::Float(0.25));
}

#[test]
fn resolve_settings_backfills_every_sidechain_parameter_by_id() {
    // Int decoding through the source mapping, including the out-of-domain
    // fallback to Auto that a corrupt control value takes.
    assert_eq!(
        resolve_with(&[(Compressor::SC_SOURCE, ParamValue::Int(0))])
            .sidechain
            .source,
        SidechainSource::Auto
    );
    assert_eq!(
        resolve_with(&[(Compressor::SC_SOURCE, ParamValue::Int(1))])
            .sidechain
            .source,
        SidechainSource::Internal
    );
    assert_eq!(
        resolve_with(&[(Compressor::SC_SOURCE, ParamValue::Int(2))])
            .sidechain
            .source,
        SidechainSource::External
    );
    assert_eq!(
        resolve_with(&[(Compressor::SC_SOURCE, ParamValue::Int(7))])
            .sidechain
            .source,
        SidechainSource::Auto
    );
    // The Bool switches and the Float frequencies/link backfill by id too.
    let resolved = resolve_with(&[
        (Compressor::SC_AUDITION, ParamValue::Bool(true)),
        (Compressor::SC_HPF_ENABLED, ParamValue::Bool(true)),
        (Compressor::SC_HPF_FREQ, ParamValue::Float(500.0)),
        (Compressor::SC_LPF_ENABLED, ParamValue::Bool(true)),
        (Compressor::SC_LPF_FREQ, ParamValue::Float(8_000.0)),
        (Compressor::SC_LINK, ParamValue::Float(0.25)),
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
    let resolved = resolve_with(&[(Compressor::INPUT_GAIN, ParamValue::Float(6.0))]);
    assert_eq!(resolved.input_gain_db, 6.0);
    assert_eq!(resolved.threshold_db, -18.0);
    assert_eq!(resolved.sidechain, SidechainSettings::default());
}

#[test]
fn validate_parameters_rejects_broken_sidechain_schemas() {
    // The default table passes.
    assert_eq!(validate_schema(default_schema()), Ok(()));

    // Missing any of the new ids is a MissingParameter like the floats.
    for id in [
        Compressor::SC_SOURCE,
        Compressor::SC_AUDITION,
        Compressor::SC_HPF_ENABLED,
        Compressor::SC_HPF_FREQ,
        Compressor::SC_LPF_ENABLED,
        Compressor::SC_LPF_FREQ,
        Compressor::SC_LINK,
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
    let index = schema_index(&specs, Compressor::SC_AUDITION);
    specs[index].domain = ParamDomain::Float { min: 0.0, max: 1.0 };
    specs[index].initial = ParamValue::Float(0.0);
    assert_eq!(
        validate_schema(specs),
        Err(ProcessorError::MissingParameter),
        "Bool parameter with a Float domain"
    );

    // So is the Int source bound as a Float.
    let mut specs = default_schema();
    let index = schema_index(&specs, Compressor::SC_SOURCE);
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
        let index = schema_index(&specs, Compressor::SC_SOURCE);
        specs[index].domain = domain;
        specs[index].initial = initial;
        assert_eq!(
            validate_schema(specs),
            Err(ProcessorError::InvalidParameterDomain),
            "source domain {domain:?}"
        );
    }

    // A frequency domain reaching outside 20..=20_000 is rejected on either
    // side, and the link domain must stay inside 0..=1.
    let mut specs = default_schema();
    let index = schema_index(&specs, Compressor::SC_HPF_FREQ);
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
    let index = schema_index(&specs, Compressor::SC_LPF_FREQ);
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
    let index = schema_index(&specs, Compressor::SC_LINK);
    specs[index].domain = ParamDomain::Float { min: 0.0, max: 2.0 };
    assert_eq!(
        validate_schema(specs),
        Err(ProcessorError::InvalidParameterDomain),
        "link domain above 1"
    );
}

#[test]
fn validate_io_admits_the_sidechain_matrix_within_the_channel_budget() {
    // A feed of width 1, 2 or 4 is accepted: the conditioner adapts it.
    for &feed_width in &[1_usize, 2, 4] {
        let io = prepared_io(4, &[(1, feed_width)]);
        assert_eq!(
            RtProcessor::<f64>::validate_io(&Compressor::new(4), &io),
            Ok(()),
            "feed width {feed_width}"
        );
    }
    // Two inputs without a bound port 1 are a numbering gap — the shape the
    // arena cannot build for a zero-width feed (slots are at least mono), so
    // it stands in for that cell of the contract matrix.
    let io = prepared_io(4, &[(2, 1)]);
    assert_eq!(
        RtProcessor::<f64>::validate_io(&Compressor::new(4), &io),
        Err(ProcessorError::InvalidIo),
        "unbound port 1 under two inputs"
    );
    // A third input port is rejected.
    let io = prepared_io(4, &[(1, 1), (2, 1)]);
    assert_eq!(
        RtProcessor::<f64>::validate_io(&Compressor::new(4), &io),
        Err(ProcessorError::InvalidIo),
        "port 2 present"
    );
    // The main width may not exceed the budget prepared at construction, and
    // the exact budget passes.
    let io = prepared_io(4, &[(1, 1)]);
    assert_eq!(
        RtProcessor::<f64>::validate_io(&Compressor::new(2), &io),
        Err(ProcessorError::InvalidIo),
        "main width above the budget"
    );
    assert_eq!(
        RtProcessor::<f64>::validate_io(&Compressor::new(4), &io),
        Ok(()),
        "main width at the budget"
    );
    // No sidechain feed at all: port 0 alone, separate or in place.
    let io = prepared_io(2, &[]);
    assert_eq!(
        RtProcessor::<f64>::validate_io(&Compressor::new(2), &io),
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
        RtProcessor::<f64>::validate_io(&Compressor::new(2), &io),
        Ok(()),
        "main only, in place"
    );
}

#[test]
fn compressor_declares_dynamic_sidechain_io() {
    assert!(RtProcessor::<f64>::supports_dynamic_sidechain_io(
        &Compressor::new(2)
    ));
}

#[test]
fn settings_deserialization_defaults_the_sidechain_and_rejects_unknown_keys() {
    use super::sidechain::wire::{self, Value};
    // A pre-sidechain settings map has no `sidechain` key; the container
    // default fills it, so old projects keep the frozen behaviour.
    let settings = wire::from_fields::<CompressorSettings>(&[
        ("threshold_db", Value::Num(-12.0)),
        ("mix", Value::Num(0.5)),
    ])
    .unwrap();
    assert_eq!(settings.threshold_db, -12.0);
    assert_eq!(settings.mix, 0.5);
    assert_eq!(settings.ratio, 4.0);
    assert_eq!(settings.sidechain, SidechainSettings::default());
    // Unknown keys are still rejected.
    let error =
        wire::from_fields::<CompressorSettings>(&[("bogus", Value::Bool(true))]).unwrap_err();
    assert!(error.to_string().contains("unknown field"), "{error}");
}
