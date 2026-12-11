//! Golden A/B regression for the builtin dynamics kernels: at default
//! settings the production `Compressor`/`Gate`/`Limiter` must render exactly
//! what the frozen pre-sidechain snapshots in [`super::golden_legacy`]
//! render. Native builds compare bit for bit; under Miri the software libm
//! varies between calls inside one process, so the comparison relaxes to the
//! 1e-12 tolerance `assert_chunkings_match` uses. A failure means a design 27
//! S3a change moved the default-parameter path and must either be reverted or
//! recorded as a new frozen revision with its reason.

use super::golden_legacy::{LegacyCompressor, LegacyGate, LegacyLimiter};
use super::*;
use crate::buffer::{BufferSlotId, FrameIo, InPlaceFrames, PreparedIo, SeparateFrames};

/// Native matrix dimensions: ~3 000 frames span several attack/hold envelope
/// time constants at every rate. Miri interprets every frame of every
/// configuration, so its run shrinks to one rate, two channel widths and 600
/// frames — the same code paths with the same signals; the extra dimensions
/// only add libm evaluations, which the native run already compares bit for
/// bit.
fn matrix_dimensions() -> (&'static [f64], &'static [usize], usize) {
    if cfg!(miri) {
        (&[48_000.0], &[1, 2], 600)
    } else {
        (&[44_100.0, 48_000.0, 96_000.0], &[1, 2, 6], 3_000)
    }
}

/// The whole-block extreme plus one mixed chunking alternating 1/7/64/256, so
/// every window boundary lands inside the envelope ramps.
fn golden_chunkings(total: usize) -> Vec<Vec<usize>> {
    let mut mixed = Vec::new();
    let mut remaining = total;
    let pattern = [1usize, 7, 64, 256];
    for &size in pattern.iter().cycle() {
        if remaining == 0 {
            break;
        }
        let take = size.min(remaining);
        mixed.push(take);
        remaining -= take;
    }
    vec![vec![total], mixed]
}

/// Deterministic matrix signal covering every detector stage, with the
/// branch reachability the golden lock needs built into the layout: silence
/// (the compressor's `-inf` level path), a low burst strictly above the
/// gate's -40 dB threshold so its envelope can climb over it, a quiet
/// stretch long enough for the 100 ms release to drop the envelope back
/// below plus the 10 ms hold to expire (the gate opens and then closes
/// again), a loud sine burst at 0.95 — past the limiter's -1 dB threshold
/// (0.891) and the compressor's -18 dB one — a strict below-threshold tail
/// (0.005), DC, and fixed-seed linear-congruential noise. Channel 0 keeps
/// full level while higher channels taper and carry their own sine phase
/// and LCG seed, so multi-channel frames always mix differing per-channel
/// amplitudes for the linked peak detector to chase.
///
/// The segment plan is sample-rate independent and sized in frames for the
/// 96 kHz worst case: the 1 ms attack needs ~230 frames to lift the 0.011
/// burst's envelope over the threshold, and the 100 ms release needs ~720
/// frames plus the 960-frame hold to close the gate again. Miri's
/// 600-frame budget cannot fit that open-close cycle, so its plan keeps the
/// opening and leaves the close to the native matrix.
fn matrix_signal(total: usize, channels: usize) -> Vec<Vec<f64>> {
    // Segment frame counts: [silence, gate low burst, gate quiet, main
    // burst, below threshold, DC]; the fixed-seed LCG noise takes the rest.
    let plan = if cfg!(miri) {
        [50usize, 150, 100, 150, 50, 50]
    } else {
        [187, 375, 1900, 300, 100, 70]
    };
    assert!(
        plan.iter().sum::<usize>() <= total,
        "segment plan exceeds the signal length"
    );
    let mut ends = [0usize; 6];
    let mut cursor = 0usize;
    for (end, length) in ends.iter_mut().zip(plan) {
        cursor += length;
        *end = cursor;
    }
    let mut signal = Vec::with_capacity(channels);
    for channel in 0..channels {
        let scale = (channels - channel) as f64 / channels as f64;
        let phase = channel as f64 * 0.13;
        let mut lcg = 0x5EED_1234_9ABC_DEF0_u64
            .wrapping_add((channel as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let samples = (0..total)
            .map(|frame| {
                if frame < ends[0] {
                    0.0
                } else if frame < ends[1] {
                    // Strictly above the gate's -40 dB threshold (0.01) yet
                    // far below every other default threshold, so only the
                    // gate opens here.
                    0.011 * scale
                } else if frame < ends[2] {
                    0.0
                } else if frame < ends[3] {
                    0.95 * scale * ((frame as f64 + phase) * 0.05).sin()
                } else if frame < ends[4] {
                    // Strictly below the gate threshold: the closed gate
                    // stays closed and the compressor's release path runs.
                    0.005 * scale
                } else if frame < ends[5] {
                    0.5 * scale
                } else {
                    lcg = lcg
                        .wrapping_mul(6_364_136_223_846_793_005)
                        .wrapping_add(1_442_695_040_888_963_407);
                    0.9 * scale * (((lcg >> 32) as u32 as f64 / (1u64 << 32) as f64) * 2.0 - 1.0)
                }
            })
            .collect::<Vec<_>>();
        signal.push(samples);
    }
    signal
}

/// One arena with an input slot plus an output slot seeded with `signal`; the
/// in-place transport processes the input slot itself, separate transports
/// write slot 1. The frozen twin cannot share storage with the production run
/// because in-place processing consumes the input, hence one arena per side.
fn golden_arena<S: ProcessingSample>(
    signal: &[Vec<f64>],
    in_place: bool,
) -> (BufferArena<S>, PreparedIo, BufferSlotId) {
    let frames = signal[0].len();
    let channels = signal.len();
    let mut arena = BufferArena::<S>::new(
        &[BufferSlotLayout {
            channels,
            capacity_frames: frames,
        }; 2],
        frames * channels * 2 * std::mem::size_of::<S>(),
    )
    .unwrap();
    let input = arena.slot(0).unwrap();
    let output = arena.slot(usize::from(!in_place)).unwrap();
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
            for (destination, source) in outputs.get_mut(0).unwrap().channels_mut().zip(signal) {
                for (destination, source) in destination.iter_mut().zip(source) {
                    *destination = S::from_f64(*source);
                }
            }
        })
        .unwrap();
    let ports = if in_place {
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
    let io = arena.prepare_io(&ports).unwrap();
    (arena, io, output)
}

fn read_slot<S: ProcessingSample>(
    arena: &mut BufferArena<S>,
    slot: BufferSlotId,
    frames: usize,
) -> Vec<Vec<f64>> {
    let read = arena
        .prepare_io(&[PortAccess::Read { port: 0, slot }])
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

/// The frozen twin under test, dispatched over the transports exactly like
/// `linked_io!` dispatches the production kernels.
enum LegacyKernel {
    Compressor(LegacyCompressor),
    Gate(LegacyGate),
    Limiter(LegacyLimiter),
}

impl LegacyKernel {
    fn process<S: ProcessingSample, Io: FrameIo<S>>(&mut self, io: &mut Io, sample_rate: f64) {
        match self {
            Self::Compressor(kernel) => kernel.process(io, sample_rate),
            Self::Gate(kernel) => kernel.process(io, sample_rate),
            Self::Limiter(kernel) => kernel.process(io, sample_rate),
        }
    }

    /// Reachability proof for the configuration just rendered: the frozen
    /// kernel's test-only bookkeeping must show that the branches this
    /// golden lock exists for actually ran. Native builds assert the full
    /// set. Under Miri only the gate's hold-exhausted close is relaxed: the
    /// open-close cycle needs the envelope to climb above -40 dB through
    /// the 1 ms attack, fall back below through the 100 ms release and then
    /// sit out the 10 ms hold — ~750 frames even in the best case at
    /// 48 kHz, beyond Miri's 600-frame budget (the hold alone is 480 of
    /// them).
    fn assert_reachable(&self) {
        match self {
            Self::Compressor(kernel) => {
                assert!(kernel.saw_positive_reduction, "compressor never reduced");
                assert!(
                    kernel.saw_silence,
                    "compressor never walked the -inf silence path"
                );
            }
            Self::Gate(kernel) => {
                assert!(kernel.ever_opened, "gate never opened");
                // Unreachable in the Miri matrix; see the doc comment.
                #[cfg(not(miri))]
                assert!(kernel.closed_after_open, "gate never closed after opening");
            }
            Self::Limiter(kernel) => {
                assert!(kernel.saw_duck, "limiter never took the instant duck");
            }
        }
    }
}

/// Renders one configuration twice through identical arenas — the production
/// kernel over its `RtProcessor` entry with the default parameter table, the
/// frozen twin through the same transport dispatch `linked_io!` uses — and
/// returns both outputs as f64 channels.
fn ab_render<S: ProcessingSample, P: RtProcessor<S>>(
    production: &mut P,
    specs: Vec<ParamSpec>,
    legacy: &mut LegacyKernel,
    signal: &[Vec<f64>],
    chunks: &[usize],
    sample_rate: f64,
    in_place: bool,
) -> (Vec<Vec<f64>>, Vec<Vec<f64>>) {
    let frames = signal[0].len();
    assert_eq!(chunks.iter().sum::<usize>(), frames);
    let (mut production_arena, production_io, production_output) =
        golden_arena::<S>(signal, in_place);
    let (mut legacy_arena, legacy_io, legacy_output) = golden_arena::<S>(signal, in_place);
    assert_eq!(production.validate_io(&production_io), Ok(()));
    let (_, mut parameters) = parameter_channel(specs, 1, 1, 4, frames as u64 + 1).unwrap();
    let bindings = parameters.bindings(PROCESSOR);
    assert_eq!(
        production.validate_parameters(parameters.view(&bindings)),
        Ok(())
    );
    let mut start = 0;
    for &count in chunks {
        let ctx = ProcessContext {
            timeline_start: start as u64,
            frames: count,
            processing_sr: sample_rate,
            ..CONTEXT
        };
        production_arena
            .with_io(&production_io, start..start + count, |io| {
                production.process(
                    &ctx,
                    io,
                    parameters.view(&bindings),
                    crate::signal::ProcessSignals::empty(&mut ()),
                )
            })
            .unwrap();
        legacy_arena
            .with_io(&legacy_io, start..start + count, |io| match io {
                ProcessIo::Separate {
                    inputs,
                    mut outputs,
                } => {
                    let mut view = SeparateFrames::new(
                        inputs.get(0).expect("validated golden input"),
                        outputs.get_mut(0).expect("validated golden output"),
                    );
                    legacy.process(&mut view, sample_rate);
                }
                ProcessIo::InPlace { mut pairs, .. } => {
                    let mut view =
                        InPlaceFrames::new(pairs.get_mut(0, 0).expect("validated golden pair"));
                    legacy.process(&mut view, sample_rate);
                }
                ProcessIo::ReadOnly { .. } => unreachable!("golden kernels require an output"),
            })
            .unwrap();
        parameters.advance(count);
        start += count;
    }
    (
        read_slot::<S>(&mut production_arena, production_output, frames),
        read_slot::<S>(&mut legacy_arena, legacy_output, frames),
    )
}

/// Native builds compare bit for bit; Miri's software libm varies between two
/// calls in the same process, so the frozen comparison relaxes to the same
/// 1e-12 tolerance `assert_chunkings_match` uses.
fn assert_golden_match(production: &[Vec<f64>], legacy: &[Vec<f64>]) {
    assert_eq!(production.len(), legacy.len());
    for (production_channel, legacy_channel) in production.iter().zip(legacy) {
        assert_eq!(production_channel.len(), legacy_channel.len());
        for (production, legacy) in production_channel.iter().zip(legacy_channel) {
            if cfg!(miri) {
                assert!(
                    (production - legacy).abs() < 1e-12,
                    "golden drift: {production} != {legacy}"
                );
            } else {
                assert_eq!(production, legacy, "golden drift");
            }
        }
    }
}

/// Drives the full matrix; every configuration rebuilds both kernels from
/// their initial state, so no configuration inherits another's envelope.
fn run_matrix<S, P, F, G>(mut new_production: F, specs: Vec<ParamSpec>, mut new_legacy: G)
where
    S: ProcessingSample,
    P: RtProcessor<S>,
    F: FnMut() -> P,
    G: FnMut() -> LegacyKernel,
{
    let (rates, widths, total) = matrix_dimensions();
    for &channels in widths {
        // The signal does not depend on the sample rate; build it once per
        // width instead of once per rate.
        let signal = matrix_signal(total, channels);
        for &sample_rate in rates {
            for chunks in golden_chunkings(total) {
                for in_place in [false, true] {
                    let mut production = new_production();
                    let mut frozen = new_legacy();
                    let (produced, snapshot) = ab_render::<S, _>(
                        &mut production,
                        specs.clone(),
                        &mut frozen,
                        &signal,
                        &chunks,
                        sample_rate,
                        in_place,
                    );
                    assert_golden_match(&produced, &snapshot);
                    frozen.assert_reachable();
                }
            }
        }
    }
}

#[test]
fn compressor_golden_matches_the_frozen_pre_sidechain_kernel() {
    fn check<S: ProcessingSample>() {
        run_matrix::<S, _, _, _>(
            // One budget covering the widest matrix row: the width loop lives
            // inside run_matrix, and the prepared budget only needs to admit
            // every row (per-width budgets are the IO contract tests' job).
            || Compressor::new(6),
            Compressor::parameters(PROCESSOR, CompressorSettings::default()).to_vec(),
            || LegacyKernel::Compressor(LegacyCompressor::default()),
        );
    }
    check::<f64>();
    check::<f32>();
}

#[test]
fn gate_golden_matches_the_frozen_pre_sidechain_kernel() {
    fn check<S: ProcessingSample>() {
        run_matrix::<S, _, _, _>(
            // One budget covering the widest matrix row: the width loop lives
            // inside run_matrix, and the prepared budget only needs to admit
            // every row (per-width budgets are the IO contract tests' job).
            || Gate::new(6),
            Gate::parameters(PROCESSOR, GateSettings::default()).to_vec(),
            || LegacyKernel::Gate(LegacyGate::default()),
        );
    }
    check::<f64>();
    check::<f32>();
}

#[test]
fn limiter_golden_matches_the_frozen_pre_sidechain_kernel() {
    fn check<S: ProcessingSample>() {
        run_matrix::<S, _, _, _>(
            // One budget covering the widest matrix row: the width loop lives
            // inside run_matrix, and the prepared budget only needs to admit
            // every row (per-width budgets are the IO contract tests' job).
            || Limiter::new(6),
            Limiter::parameters(PROCESSOR, LimiterSettings::default()).to_vec(),
            || LegacyKernel::Limiter(LegacyLimiter::default()),
        );
    }
    check::<f64>();
    check::<f32>();
}
