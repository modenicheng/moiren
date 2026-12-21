//! Shared harness for the compressor, gate and limiter sidechain tests. These
//! modules live under the same `processor::tests` tree, so the arena setup and
//! the segmented render loop exist once here instead of once per kernel.

use super::*;
use crate::buffer::PreparedIo;
use moiren_core::protocol::{ApplyAt, ParameterId, ParameterRequest, ReplyCode};

/// Separate IO: the main input/output at width `main`, then one `Read` port
/// per `(port, width)` entry. The explicit port numbers let the matrix also
/// express the shapes `BufferSlotLayout` cannot (a two-input layout whose
/// port 1 is unbound is the numbering-gap twin of a zero-width feed).
pub(super) fn prepared_io(main: usize, feeds: &[(u16, usize)]) -> PreparedIo {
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

pub(super) fn db(value: f64) -> f64 {
    10.0_f64.powf(value / 20.0)
}

pub(super) fn close(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 2e-6, "{actual} != {expected}");
}

/// The signal as the arena stores it for `S`: the pass-through claims compare
/// against this, since an f32 seed narrows the f64 test signal.
pub(super) fn seeded<S: ProcessingSample>(channels: &[Vec<f64>]) -> Vec<Vec<f64>> {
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
pub(super) fn assert_equal(actual: &[f64], expected: &[f64]) {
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

/// Renders the main input plus an optional sidechain feed through one kernel.
/// `side` rides port 1 (`None` keeps the port unconnected, so an `Auto`
/// source detects internally); its outer slice is the feed's channel count
/// and may have any nonzero width. `events` are `(parameter, frame, value,
/// ramp_frames)` parameter switches at their absolute frame; a zero ramp
/// jumps instantly while a longer one interpolates, and the runtime is
/// segmented so a mid-chunk event splits the render there.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_kernel<S: ProcessingSample, P: RtProcessor<S>>(
    mut processor: P,
    specs: Vec<ParamSpec>,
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
    let (mut control, mut parameters) =
        parameter_channel(specs, 1, 1, 16, frames as u64 + 1).unwrap();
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
    RtProcessor::<S>::validate_io(&processor, &io).unwrap();
    RtProcessor::<S>::validate_parameters(&processor, parameters.view(&bindings)).unwrap();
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
                    processor.process(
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
