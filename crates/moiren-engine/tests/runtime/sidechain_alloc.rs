//! Zero-allocation evidence for the sidechain-ready dynamics kernels
//! (design 27, S3a-8): Compressor, Ducker, Gate and Limiter must render whole blocks
//! without a single heap allocation, deallocation or reallocation on the
//! engine path, with parameter automation running, both with and without a
//! wired sidechain feed. The Delay and Eq kernels get the same per-block
//! evidence for their parameter automation (and Eq's band enable switch).
//!
//! The heap counter alone would pass a dead kernel, so every case also pins
//! the behaviour of the exact path it must reach, with inequality/tolerance
//! assertions only (CI's Miri runs this file with float nondeterminism):
//!
//! * plain automation: the threshold ramp deepens the reduction (or closes
//!   the gate), so the detector/envelope/gain path and the ramp plumbing
//!   really ran;
//! * wired feed: the output differs from an unconnected-feed render of the
//!   same settings (the feed attenuates the compressor/limiter and opens the
//!   gate), the mono feed fans out over the stereo detection width, the
//!   per-channel (unlinked) branch leaves one channel attenuated while the
//!   other recovers, audition rides the conditioned detector, the HPF strips
//!   a DC feed, and the discrete source selection switches the detector
//!   between main and feed;
//! * link switch: dropping `SC_LINK` mid-render seeds the unlinked slots
//!   with slot 0's running envelope, so the switched render differs from
//!   both the always-linked and the always-unlinked references while matching
//!   the linked one before the switch;
//! * gate expander/duck: the ratio step leaves the hard gate for the
//!   expander curve, the knee ramp fattens the curve near the threshold, and
//!   the duck toggle attenuates while the detector is open.
//!
//! Scale is Miri-bound: each tracked case renders at
//! most ten blocks of at most 256 frames, plus short references.
use super::allocation::track_heap;
use moiren_core::protocol::{
    ApplyAt, ParamValue, ParameterId, ParameterKey, ParameterRequest, ProcessorId, ReplyCode,
};
use moiren_engine::{
    boundary::{
        AudioReader, BoundaryReport, RtAudioSource, SinkAdapter, SourceAdapter, audio_bridge,
    },
    buffer::{AudioBlockMut, BufferArena, BufferSlotLayout, PortAccess},
    control::{ControlPort, ParamSpec, parameter_channel},
    processor::{
        Compressor, CompressorSettings, Delay, DelaySettings, Ducker, DuckerSettings, Eq, EqBand,
        EqSettings, Expander, ExpanderSettings, Gate, GateSettings, Limiter, LimiterSettings,
        ProcessContext, RtProcessor, SidechainSettings,
    },
    runtime::{
        Engine, EngineConfig, ExecutionPlan, OpSpec, PreparedPlan, ProcessorInstance,
        RetireOutcome, RtResources,
    },
    sample::ProcessingSample,
};

const DYN: ProcessorId = ProcessorId(2);
const MAIN_SRC: ProcessorId = ProcessorId(0);
const SIDE_SRC: ProcessorId = ProcessorId(1);
const SINK: ProcessorId = ProcessorId(4);
const REV: u64 = 1;
const EPOCH: u64 = 1;
/// A low rate so the 5 ms audition crossfade and the 50 ms release glides
/// move within a few dozen frames of the short render.
const SR: f64 = 1_000.0;
/// Longest single block any case renders; slots and the engine are prepared
/// for it.
const MAX_CHUNK: usize = 256;
/// The main-input bridge holds one pass's whole timeline (328 frames).
const BRIDGE_FRAMES: usize = 512;
const HORIZON: u64 = 4_096;
/// Varying block lengths: no case may hold for one block size only.
const CHUNKS: [usize; 4] = [1, 7, 64, 256];

fn db(value: f64) -> f64 {
    10.0_f64.powf(value / 20.0)
}

/// Constant per-channel feed source: the wired-feed cases need detection
/// channels with independent levels, which `ConstantSource` cannot express.
/// Fills the prepared slots in place, so it stays allocation-free like the
/// render path it feeds.
struct ChannelLevelsSource {
    levels: [f64; 2],
    width: usize,
}
impl<S: ProcessingSample> RtAudioSource<S> for ChannelLevelsSource {
    fn channel_count(&self) -> usize {
        self.width
    }
    fn read(&mut self, ctx: &ProcessContext, mut output: AudioBlockMut<'_, S>) -> BoundaryReport {
        for (channel, &level) in self.levels.iter().enumerate().take(self.width) {
            output.channel_mut(channel).fill(S::from_f64(level));
        }
        BoundaryReport {
            transferred_frames: ctx.frames,
            ..BoundaryReport::default()
        }
    }
}

/// Hand-built engine around one dynamics kernel: `main` is the per-channel
/// main-input timeline (always stereo), `side` the constant feed levels
/// (`None` leaves port 1 unconnected), `events` the parameter automation
/// submitted before the first block. The control port travels with the engine
/// so the parameter channel outlives every render.
fn rig<S: ProcessingSample, P: RtProcessor<S> + 'static>(
    processor: P,
    specs: Vec<ParamSpec>,
    main: &[Vec<f64>],
    side: Option<&[f64]>,
    events: &[(ParameterId, u64, ParamValue, u32)],
) -> (Engine<S>, ControlPort, AudioReader<S>) {
    rig_at_revision::<S, P>(processor, specs, main, side, events, REV)
}

/// [`rig`] at an explicit plan revision, for the candidate plan a test
/// publishes through `enable_plan_switching`.
fn rig_at_revision<S: ProcessingSample, P: RtProcessor<S> + 'static>(
    processor: P,
    specs: Vec<ParamSpec>,
    main: &[Vec<f64>],
    side: Option<&[f64]>,
    events: &[(ParameterId, u64, ParamValue, u32)],
    revision: u64,
) -> (Engine<S>, ControlPort, AudioReader<S>) {
    let channels = main.len();
    assert_eq!(channels, 2, "the cases drive the stereo main width");
    let frames = main[0].len();
    let mut layouts = vec![
        BufferSlotLayout {
            channels,
            capacity_frames: MAX_CHUNK,
        },
        BufferSlotLayout {
            channels,
            capacity_frames: MAX_CHUNK,
        },
    ];
    if let Some(side) = side {
        layouts.push(BufferSlotLayout {
            channels: side.len(),
            capacity_frames: MAX_CHUNK,
        });
    }
    let arena = BufferArena::<S>::new(&layouts, 1 << 20).unwrap();
    let main_slot = arena.slot(0).unwrap();
    let out_slot = arena.slot(1).unwrap();
    let side_slot = side.map(|_| arena.slot(2).unwrap());
    // The main input rides an audio bridge so a case can script an arbitrary
    // per-channel timeline; the feed levels are block constants.
    let (mut input_writer, input_reader) =
        audio_bridge::<S>(channels, BRIDGE_FRAMES, 1 << 20).unwrap();
    let mut interleaved = vec![S::ZERO; frames * channels];
    for (frame, chunk) in interleaved.chunks_mut(channels).enumerate() {
        for (channel, cell) in chunk.iter_mut().enumerate() {
            *cell = S::from_f64(main[channel][frame]);
        }
    }
    let report = input_writer.write_interleaved(&interleaved).unwrap();
    assert_eq!(
        report.transferred_frames, frames,
        "input bridge accepted the whole timeline"
    );
    let (output_writer, output_reader) =
        audio_bridge::<S>(channels, BRIDGE_FRAMES, 1 << 20).unwrap();

    let source_io = arena
        .prepare_io(&[PortAccess::Write {
            port: 0,
            slot: main_slot,
        }])
        .unwrap();
    let mut dynamics_ports = vec![
        PortAccess::Read {
            port: 0,
            slot: main_slot,
        },
        PortAccess::Write {
            port: 0,
            slot: out_slot,
        },
    ];
    if let Some(slot) = side_slot {
        dynamics_ports.push(PortAccess::Read { port: 1, slot });
    }
    let dynamics_io = arena.prepare_io(&dynamics_ports).unwrap();
    let sink_io = arena
        .prepare_io(&[PortAccess::Read {
            port: 0,
            slot: out_slot,
        }])
        .unwrap();
    let side_io = side_slot.map(|slot| {
        arena
            .prepare_io(&[PortAccess::Write { port: 0, slot }])
            .unwrap()
    });

    let mut instances = vec![ProcessorInstance::new(
        MAIN_SRC,
        SourceAdapter(input_reader),
    )];
    let mut operations = vec![OpSpec {
        processor: MAIN_SRC,
        io: source_io,
    }];
    if let (Some(levels), Some(io)) = (side, side_io) {
        let width = levels.len();
        instances.push(ProcessorInstance::new(
            SIDE_SRC,
            SourceAdapter(ChannelLevelsSource {
                levels: [levels[0], levels.get(1).copied().unwrap_or(levels[0])],
                width,
            }),
        ));
        operations.push(OpSpec {
            processor: SIDE_SRC,
            io,
        });
    }
    instances.push(ProcessorInstance::new(DYN, processor));
    operations.push(OpSpec {
        processor: DYN,
        io: dynamics_io,
    });
    instances.push(ProcessorInstance::new(SINK, SinkAdapter(output_writer)));
    operations.push(OpSpec {
        processor: SINK,
        io: sink_io,
    });
    let resources = RtResources::new(instances).unwrap();

    let (mut control, parameters) = parameter_channel(specs, revision, EPOCH, 16, HORIZON).unwrap();
    for (index, &(parameter, at, value, ramp_frames)) in events.iter().enumerate() {
        assert_eq!(
            control
                .submit(
                    ParameterRequest {
                        request_id: index as u64 + 1,
                        plan_revision: revision,
                        timeline_epoch: EPOCH,
                        target: ParameterKey {
                            processor: DYN,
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
    let config = EngineConfig {
        processing_sr: SR,
        max_block_frames: MAX_CHUNK,
        max_events_per_block: 8,
    };
    let plan = ExecutionPlan::prepare(arena, operations, &resources, &parameters, config).unwrap();
    let engine = Engine::new(plan, resources, parameters).unwrap();
    (engine, control, output_reader)
}

/// f64 entry of [`rig`]: the dynamics kernels implement `RtProcessor` for
/// both precisions, so the f64-only cases must pin the sample type here.
fn rig64<P: RtProcessor<f64> + 'static>(
    processor: P,
    specs: Vec<ParamSpec>,
    main: &[Vec<f64>],
    side: Option<&[f64]>,
    events: &[(ParameterId, u64, ParamValue, u32)],
) -> (Engine<f64>, ControlPort, AudioReader<f64>) {
    rig::<f64, P>(processor, specs, main, side, events)
}

/// Renders `chunks` with a per-block heap assertion (the readout sits around
/// every single block, like the existing compressor case), then drains the
/// sink into per-channel f64.
fn render_and_drain<S: ProcessingSample>(
    engine: &mut Engine<S>,
    output: &mut AudioReader<S>,
    chunks: &[usize],
) -> Vec<Vec<f64>> {
    for &count in chunks {
        let (result, heap) = track_heap(|| engine.render(count));
        result.unwrap();
        assert_eq!(
            heap,
            (0, 0, 0),
            "a {count}-frame block left heap traffic on the render path"
        );
    }
    let total: usize = chunks.iter().sum();
    let channels = output.channel_count();
    let mut interleaved = vec![S::ZERO; total * channels];
    output.read_interleaved(&mut interleaved).unwrap();
    (0..channels)
        .map(|channel| {
            (0..total)
                .map(|frame| interleaved[frame * channels + channel].to_f64())
                .collect()
        })
        .collect()
}

/// A quiet stereo main: below every threshold used here, so only a wired
/// feed can drive the detector.
fn quiet_main() -> Vec<Vec<f64>> {
    vec![vec![0.01; 328], vec![0.01; 328]]
}

/// One drained render pass, per-channel f64.
type Render = Vec<Vec<f64>>;

#[test]
fn plain_compressor_automation_renders_allocation_free_in_both_precisions() {
    fn check<S: ProcessingSample>() {
        let settings = CompressorSettings {
            threshold_db: -12.0,
            ratio: 4.0,
            attack_ms: 0.0,
            release_ms: 0.0,
            knee_db: 0.0,
            ..CompressorSettings::default()
        };
        let loud = vec![vec![1.0; 328], vec![1.0; 328]];
        let events = [
            (Compressor::THRESHOLD, 64, ParamValue::Float(-24.0), 64),
            (Compressor::ATTACK, 128, ParamValue::Float(50.0), 32),
            (Compressor::RELEASE, 200, ParamValue::Float(20.0), 0),
        ];
        let (mut engine, _control, mut output) = rig::<S, _>(
            Compressor::new(2),
            Compressor::parameters(DYN, settings).to_vec(),
            &loud,
            None,
            &events,
        );
        let out = render_and_drain(&mut engine, &mut output, &CHUNKS);
        // The loud input must actually reduce (a dead kernel would sit at
        // unity and still pass the heap counter).
        assert!(
            out[0][50] < 0.45,
            "compressor did not reduce: {}",
            out[0][50]
        );
        // The threshold ramp deepened the reduction: the automated ramp really
        // reached the detector.
        assert!(
            out[0][300] < out[0][50] - 0.15,
            "threshold ramp had no effect: {} vs {}",
            out[0][50],
            out[0][300]
        );
        // The linked fast path fills both channels with slot 0's gain.
        assert!(
            (out[1][300] - out[0][300]).abs() < 1e-9,
            "linked channels diverged: {} vs {}",
            out[0][300],
            out[1][300]
        );
    }
    check::<f32>();
    check::<f64>();
}

#[test]
fn plain_gate_automation_renders_allocation_free_in_both_precisions() {
    fn check<S: ProcessingSample>() {
        let settings = GateSettings {
            threshold_db: -30.0,
            attack_ms: 0.0,
            release_ms: 0.0,
            hold_ms: 0.0,
            range_db: -80.0,
            ..GateSettings::default()
        };
        let level = db(-17.0);
        let input = vec![vec![level; 328], vec![level; 328]];
        let events = [
            (Gate::THRESHOLD, 64, ParamValue::Float(-12.0), 64),
            (Gate::RELEASE, 200, ParamValue::Float(200.0), 0),
        ];
        let (mut engine, _control, mut output) = rig::<S, _>(
            Gate::new(2),
            Gate::parameters(DYN, settings).to_vec(),
            &input,
            None,
            &events,
        );
        let out = render_and_drain(&mut engine, &mut output, &CHUNKS);
        // Open while the level sits above the threshold: the gate passes.
        assert!(out[0][50] > 0.13, "open gate did not pass: {}", out[0][50]);
        // The threshold ramp up crosses the level mid-render and the gate
        // closes onto the range floor: the automated ramp really reached the
        // detector.
        assert!(out[0][300] < 5e-5, "gate never closed: {}", out[0][300]);
        assert!(
            out[0][300] < out[0][50] * 0.01,
            "threshold ramp had no effect: {} vs {}",
            out[0][50],
            out[0][300]
        );
    }
    check::<f32>();
    check::<f64>();
}

#[test]
fn plain_limiter_automation_renders_allocation_free_in_both_precisions() {
    fn check<S: ProcessingSample>() {
        let settings = LimiterSettings {
            threshold_db: -12.0,
            release_ms: 50.0,
            ..LimiterSettings::default()
        };
        let loud = vec![vec![1.0; 328], vec![1.0; 328]];
        let events = [
            (Limiter::THRESHOLD, 64, ParamValue::Float(-24.0), 64),
            (Limiter::RELEASE, 200, ParamValue::Float(20.0), 32),
        ];
        let (mut engine, _control, mut output) = rig::<S, _>(
            Limiter::new(2),
            Limiter::parameters(DYN, settings).to_vec(),
            &loud,
            None,
            &events,
        );
        let out = render_and_drain(&mut engine, &mut output, &CHUNKS);
        // Full scale against -12 dB: the limiter holds the peak near the
        // threshold amplitude.
        assert!(
            out[0][50] > 0.2 && out[0][50] < 0.35,
            "limiter did not engage: {}",
            out[0][50]
        );
        // The threshold ramp down deepens the limiting: the ramp really
        // reached the detector.
        assert!(
            out[0][300] < out[0][50] - 0.15,
            "threshold ramp had no effect: {} vs {}",
            out[0][50],
            out[0][300]
        );
    }
    check::<f32>();
    check::<f64>();
}

#[test]
fn wired_compressor_feed_conditions_detection_allocation_free() {
    let settings = CompressorSettings {
        threshold_db: -12.0,
        ratio: 4.0,
        attack_ms: 0.0,
        release_ms: 0.0,
        knee_db: 0.0,
        ..CompressorSettings::default()
    };
    let specs = Compressor::parameters(DYN, settings).to_vec();
    let main = quiet_main();
    // Mono feed over a stereo main (the channel-adaptation path), all
    // sidechain schema families exercised: discrete source and switch steps,
    // a frequency ramp over an enabled filter, audition on/off.
    let events = [
        (Compressor::SC_SOURCE, 64, ParamValue::Int(1), 0),
        (Compressor::SC_LPF_ENABLED, 96, ParamValue::Bool(true), 0),
        (Compressor::SC_SOURCE, 128, ParamValue::Int(0), 0),
        (Compressor::SC_LPF_FREQ, 160, ParamValue::Float(3000.0), 64),
        (Compressor::SC_AUDITION, 192, ParamValue::Bool(true), 0),
        (Compressor::SC_AUDITION, 224, ParamValue::Bool(false), 0),
        (Compressor::SC_HPF_ENABLED, 256, ParamValue::Bool(true), 0),
        (Compressor::SC_HPF_FREQ, 260, ParamValue::Float(300.0), 32),
    ];
    let (mut engine, _control, mut output) = rig64(
        Compressor::new(2),
        specs.clone(),
        &main,
        Some(&[1.0]),
        &events,
    );
    let feed = render_and_drain(&mut engine, &mut output, &CHUNKS);
    // Reference: the same settings and input with the feed unconnected.
    let (mut engine, _control, mut output) =
        rig64(Compressor::new(2), specs.clone(), &main, None, &[]);
    let bare = render_and_drain(&mut engine, &mut output, &[1, 7, 64]);
    // The connected feed drives the detector: the quiet main is compressed
    // although it never crosses the threshold itself. This is the proof the
    // external-detection path ran at all.
    assert!(
        feed[0][40] < bare[0][40] - 0.003,
        "the feed did not attenuate: {} vs {}",
        feed[0][40],
        bare[0][40]
    );
    // Forced internal ignores the same loud feed (unity again); Auto follows
    // it again afterwards: the discrete source step really switched the
    // detector's input.
    assert!(
        feed[0][100] > feed[0][40] + 0.003,
        "internal source kept compressing: {}",
        feed[0][100]
    );
    assert!(
        feed[0][170] < feed[0][100] - 0.003,
        "auto source did not return to the feed: {}",
        feed[0][170]
    );
    // Audition at full mix rides the conditioned detector (the LPF passes the
    // feed's DC through, so the detection signal stays loud); releasing it
    // returns to the plain compressed main.
    assert!(
        feed[0][210] > 0.5,
        "audition never mixed in: {}",
        feed[0][210]
    );
    assert!(
        feed[0][240] < feed[0][210] - 0.4,
        "audition never released: {}",
        feed[0][240]
    );
    // The HPF strips the DC energy out of the feed, so the detector decays
    // and the reduction eases back to unity.
    assert!(
        feed[0][327] > feed[0][240] + 0.003,
        "the HPF did not change the detector's view: {}",
        feed[0][327]
    );
    // Stereo feed with the link ramping to 0: the per-channel branch must
    // leave the loud feed channel reduced and the quiet one recovered.
    let events = [(Compressor::SC_LINK, 96, ParamValue::Float(0.0), 64)];
    let (mut engine, _control, mut output) = rig64(
        Compressor::new(2),
        specs,
        &main,
        Some(&[1.0, 0.01]),
        &events,
    );
    let unlinked = render_and_drain(&mut engine, &mut output, &CHUNKS);
    assert!(
        unlinked[0][250] < 0.006,
        "loud channel recovered: {}",
        unlinked[0][250]
    );
    assert!(
        unlinked[1][250] > 0.008,
        "quiet channel stayed reduced: {}",
        unlinked[1][250]
    );
    assert!(
        unlinked[0][250] < unlinked[1][250] - 0.003,
        "unlinked channels did not diverge: {} vs {}",
        unlinked[0][250],
        unlinked[1][250]
    );
}

#[test]
fn wired_gate_feed_conditions_detection_allocation_free() {
    let settings = GateSettings {
        threshold_db: -12.0,
        attack_ms: 0.0,
        release_ms: 0.0,
        hold_ms: 0.0,
        range_db: -80.0,
        ..GateSettings::default()
    };
    let specs = Gate::parameters(DYN, settings).to_vec();
    let main = quiet_main();
    let events = [
        (Gate::SC_SOURCE, 64, ParamValue::Int(1), 0),
        (Gate::SC_LPF_ENABLED, 96, ParamValue::Bool(true), 0),
        (Gate::SC_SOURCE, 128, ParamValue::Int(0), 0),
        (Gate::SC_LPF_FREQ, 160, ParamValue::Float(3000.0), 64),
        (Gate::SC_AUDITION, 192, ParamValue::Bool(true), 0),
        (Gate::SC_AUDITION, 224, ParamValue::Bool(false), 0),
        (Gate::SC_HPF_ENABLED, 256, ParamValue::Bool(true), 0),
        (Gate::SC_HPF_FREQ, 260, ParamValue::Float(300.0), 32),
    ];
    let (mut engine, _control, mut output) =
        rig64(Gate::new(2), specs.clone(), &main, Some(&[1.0]), &events);
    let feed = render_and_drain(&mut engine, &mut output, &CHUNKS);
    // Reference: no feed, so the quiet main keeps the gate closed on the
    // range floor.
    let (mut engine, _control, mut output) = rig64(Gate::new(2), specs.clone(), &main, None, &[]);
    let bare = render_and_drain(&mut engine, &mut output, &[1, 7, 64]);
    // The loud feed opens the gate over the quiet main: the external
    // detection path ran.
    assert!(
        feed[0][40] > bare[0][40] + 0.005,
        "the feed did not open the gate: {} vs {}",
        feed[0][40],
        bare[0][40]
    );
    // Forced internal closes the gate again; Auto reopens it on the feed.
    assert!(
        feed[0][100] < feed[0][40] - 0.005,
        "internal source kept the gate open: {}",
        feed[0][100]
    );
    assert!(
        feed[0][170] > feed[0][100] + 0.005,
        "auto source did not return to the feed: {}",
        feed[0][170]
    );
    // Audition rides the conditioned detector: the loud feed at full mix.
    assert!(
        feed[0][210] > 0.5,
        "audition never mixed in: {}",
        feed[0][210]
    );
    assert!(
        feed[0][240] > feed[0][100] + 0.005,
        "audition never released: {}",
        feed[0][240]
    );
    // The HPF removes the DC feed energy: the detector decays and the gate
    // closes onto the range floor.
    assert!(
        feed[0][327] < feed[0][240] * 0.1,
        "the HPF did not change the detector's view: {}",
        feed[0][327]
    );
    // Stereo feed, link ramped to 0: per-channel detection opens the loud
    // feed channel's gate and closes the quiet one.
    let events = [(Gate::SC_LINK, 96, ParamValue::Float(0.0), 64)];
    let (mut engine, _control, mut output) =
        rig64(Gate::new(2), specs, &main, Some(&[1.0, 0.01]), &events);
    let unlinked = render_and_drain(&mut engine, &mut output, &CHUNKS);
    assert!(
        unlinked[0][250] > 0.008,
        "loud channel closed: {}",
        unlinked[0][250]
    );
    assert!(
        unlinked[1][250] < 1e-5,
        "quiet channel stayed open: {}",
        unlinked[1][250]
    );
    assert!(
        unlinked[0][250] > unlinked[1][250] + 0.005,
        "unlinked channels did not diverge: {} vs {}",
        unlinked[0][250],
        unlinked[1][250]
    );
}

#[test]
fn wired_limiter_feed_conditions_detection_allocation_free() {
    let settings = LimiterSettings {
        threshold_db: -12.0,
        release_ms: 50.0,
        ..LimiterSettings::default()
    };
    let specs = Limiter::parameters(DYN, settings).to_vec();
    let main = quiet_main();
    let events = [
        (Limiter::SC_SOURCE, 64, ParamValue::Int(1), 0),
        (Limiter::SC_LPF_ENABLED, 96, ParamValue::Bool(true), 0),
        (Limiter::SC_SOURCE, 128, ParamValue::Int(0), 0),
        (Limiter::SC_LPF_FREQ, 160, ParamValue::Float(3000.0), 64),
        (Limiter::SC_AUDITION, 192, ParamValue::Bool(true), 0),
        (Limiter::SC_AUDITION, 224, ParamValue::Bool(false), 0),
        (Limiter::SC_HPF_ENABLED, 256, ParamValue::Bool(true), 0),
        (Limiter::SC_HPF_FREQ, 260, ParamValue::Float(300.0), 32),
    ];
    let (mut engine, _control, mut output) =
        rig64(Limiter::new(2), specs.clone(), &main, Some(&[1.0]), &events);
    let feed = render_and_drain(&mut engine, &mut output, &CHUNKS);
    // Reference: no feed, so the quiet main never limits.
    let (mut engine, _control, mut output) =
        rig64(Limiter::new(2), specs.clone(), &main, None, &[]);
    let bare = render_and_drain(&mut engine, &mut output, &[1, 7, 64]);
    // The loud feed drives the limiter onto the quiet main.
    assert!(
        feed[0][40] < bare[0][40] - 0.002,
        "the feed did not attenuate: {} vs {}",
        feed[0][40],
        bare[0][40]
    );
    // Forced internal releases the gain back toward unity (the 50 ms release
    // glide is visible); Auto re-engages instantly.
    assert!(
        feed[0][100] > feed[0][40] + 0.002,
        "internal source kept limiting: {}",
        feed[0][100]
    );
    assert!(
        feed[0][170] < feed[0][100] - 0.002,
        "auto source did not return to the feed: {}",
        feed[0][170]
    );
    // Audition rides the conditioned detector at full mix.
    assert!(
        feed[0][210] > 0.5,
        "audition never mixed in: {}",
        feed[0][210]
    );
    assert!(
        feed[0][240] < feed[0][210] - 0.4,
        "audition never released: {}",
        feed[0][240]
    );
    // The HPF strips the DC feed: the detector decays and the gain recovers.
    assert!(
        feed[0][327] > feed[0][240] + 0.003,
        "the HPF did not change the detector's view: {}",
        feed[0][327]
    );
    // Stereo feed, link ramped to 0: per-channel detection limits the loud
    // feed channel and releases the quiet one.
    let events = [(Limiter::SC_LINK, 96, ParamValue::Float(0.0), 64)];
    let (mut engine, _control, mut output) =
        rig64(Limiter::new(2), specs, &main, Some(&[1.0, 0.01]), &events);
    let unlinked = render_and_drain(&mut engine, &mut output, &CHUNKS);
    assert!(
        unlinked[0][250] < 0.006,
        "loud channel recovered: {}",
        unlinked[0][250]
    );
    assert!(
        unlinked[1][250] > 0.008,
        "quiet channel stayed limited: {}",
        unlinked[1][250]
    );
    assert!(
        unlinked[0][250] < unlinked[1][250] - 0.003,
        "unlinked channels did not diverge: {} vs {}",
        unlinked[0][250],
        unlinked[1][250]
    );
}

/// Renders the link-switch scenario for one kernel (f64): a loud and a quiet
/// channel run linked until frame 64, then `SC_LINK` drops to 0.5 in one
/// step. Returns the switched render plus the always-linked and the
/// always-half references. `link` is the kernel's own `SC_LINK` constant.
fn link_switch<P: RtProcessor<f64> + 'static>(
    processor: impl Fn() -> P,
    specs: impl Fn(Option<f64>) -> Vec<ParamSpec>,
    link: ParameterId,
    loud: f64,
    quiet: f64,
) -> (Render, Render, Render) {
    let main = vec![vec![loud; 328], vec![quiet; 328]];
    let events = [(link, 64, ParamValue::Float(0.5), 0)];
    let (mut engine, _control, mut output) =
        rig::<f64, P>(processor(), specs(None), &main, None, &events);
    let switched = render_and_drain(&mut engine, &mut output, &CHUNKS);
    let (mut engine, _control, mut output) =
        rig::<f64, P>(processor(), specs(None), &main, None, &[]);
    let linked = render_and_drain(&mut engine, &mut output, &CHUNKS);
    let (mut engine, _control, mut output) =
        rig::<f64, P>(processor(), specs(Some(0.5)), &main, None, &[]);
    let half = render_and_drain(&mut engine, &mut output, &CHUNKS);
    (switched, linked, half)
}

/// The switched render must match the always-linked one before the switch,
/// then leave both references behind at `later`: staying linked would keep
/// the quiet channel on the loud channel's gain forever, while a from-scratch
/// unlinked run never carried the envelope state the seed copy is supposed
/// to hand over.
fn assert_link_switch(
    switched: &Render,
    linked: &Render,
    half: &Render,
    later: usize,
    quiet_recovers: bool,
) {
    // Before the switch the two identical linked runs agree.
    for channel in 0..2 {
        assert!(
            (switched[channel][50] - linked[channel][50]).abs() < 1e-9,
            "pre-switch render diverged from the linked run: {} vs {}",
            switched[channel][50],
            linked[channel][50]
        );
    }
    // Slot 0's own level is unaffected by the link drop, so the loud channel
    // keeps tracking the linked curve.
    assert!(
        (switched[0][later] - linked[0][later]).abs() < 1e-6,
        "the loud channel moved off the linked curve: {} vs {}",
        switched[0][later],
        linked[0][later]
    );
    // The quiet channel sits strictly apart from both references: it left the
    // linked gain (otherwise it would equal the linked run) and it still
    // carries the seeded envelope (otherwise a reset would collapse onto the
    // always-half run's settled value).
    assert!(
        (switched[1][later] - linked[1][later]).abs() > 1e-3,
        "the quiet channel stayed linked: {} vs {}",
        switched[1][later],
        linked[1][later]
    );
    assert!(
        (switched[1][later] - half[1][later]).abs() > 1e-3,
        "the quiet channel forgot its envelope: {} vs {}",
        switched[1][later],
        half[1][later]
    );
    // Direction pin: the compressor/limiter quiet channel recovers upward
    // from the linked reduction; the gate's closes downward from the open
    // gain.
    if quiet_recovers {
        assert!(
            switched[1][later] > linked[1][later],
            "the quiet channel did not recover: {} vs {}",
            switched[1][later],
            linked[1][later]
        );
    } else {
        assert!(
            switched[1][later] < linked[1][later],
            "the quiet channel did not close: {} vs {}",
            switched[1][later],
            linked[1][later]
        );
    }
}

#[test]
fn compressor_link_switch_seeds_slots_allocation_free() {
    let specs = |link: Option<f64>| {
        Compressor::parameters(
            DYN,
            CompressorSettings {
                threshold_db: -12.0,
                ratio: 4.0,
                attack_ms: 0.0,
                release_ms: 50.0,
                knee_db: 0.0,
                sidechain: SidechainSettings {
                    stereo_link: link.unwrap_or(1.0),
                    ..SidechainSettings::default()
                },
                ..CompressorSettings::default()
            },
        )
        .to_vec()
    };
    // Channel 0 at 0 dB, channel 1 at -20 dB: linked, both ride the loud
    // reduction; half-linked, the quiet channel blends to -10 dB and recovers
    // through the release. At frame 130 (66 frames after the switch) the
    // recovery is far enough along to separate all three runs.
    let (switched, linked, half) =
        link_switch(|| Compressor::new(2), specs, Compressor::SC_LINK, 1.0, 0.1);
    assert_link_switch(&switched, &linked, &half, 130, true);
}

#[test]
fn gate_link_switch_seeds_slots_allocation_free() {
    let specs = |link: Option<f64>| {
        Gate::parameters(
            DYN,
            GateSettings {
                threshold_db: -12.0,
                attack_ms: 0.0,
                release_ms: 100.0,
                hold_ms: 0.0,
                range_db: -80.0,
                sidechain: SidechainSettings {
                    stereo_link: link.unwrap_or(1.0),
                    ..SidechainSettings::default()
                },
                ..GateSettings::default()
            },
        )
        .to_vec()
    };
    // Channel 0 keeps the gate open; channel 1 is far below the threshold.
    // Half-linked, its blended level sqrt(0.03) closes its own gate from
    // frame 0, while the switched run inherits the seeded open envelope and
    // only glides shut well past the switch.
    let (switched, linked, half) = link_switch(|| Gate::new(2), specs, Gate::SC_LINK, 1.0, 0.03);
    assert_link_switch(&switched, &linked, &half, 327, false);
}

#[test]
fn limiter_link_switch_seeds_slots_allocation_free() {
    let specs = |link: Option<f64>| {
        Limiter::parameters(
            DYN,
            LimiterSettings {
                threshold_db: -12.0,
                release_ms: 50.0,
                sidechain: SidechainSettings {
                    stereo_link: link.unwrap_or(1.0),
                    ..SidechainSettings::default()
                },
                ..LimiterSettings::default()
            },
        )
        .to_vec()
    };
    // Channel 0 at 0 dB, channel 1 at -20 dB: half-linked, its blended peak
    // sqrt(0.1) still exceeds the threshold but needs far less limiting, so
    // the seeded gain recovers upward through the release.
    let (switched, linked, half) =
        link_switch(|| Limiter::new(2), specs, Limiter::SC_LINK, 1.0, 0.1);
    assert_link_switch(&switched, &linked, &half, 130, true);
}

#[test]
fn gate_expander_and_duck_switching_renders_allocation_free() {
    let settings = GateSettings {
        threshold_db: -12.0,
        attack_ms: 0.0,
        release_ms: 0.0,
        hold_ms: 0.0,
        range_db: -80.0,
        ..GateSettings::default()
    };
    // Loud while the duck toggle lands, then a level that sits inside the
    // knee-20 window once the knee ramp arrives.
    let mut input = vec![vec![1.0; 64], vec![1.0; 64]];
    let tail = vec![db(-17.0); 192];
    input[0].extend_from_slice(&tail);
    input[1].extend_from_slice(&tail);
    let events = [
        (Gate::DUCK, 32, ParamValue::Bool(true), 0),
        (Gate::DUCK, 64, ParamValue::Bool(false), 0),
        (Gate::RATIO, 128, ParamValue::Float(2.0), 0),
        (Gate::KNEE, 192, ParamValue::Float(20.0), 32),
    ];
    let (mut engine, _control, mut output) = rig64(
        Gate::new(2),
        Gate::parameters(DYN, settings).to_vec(),
        &input,
        None,
        &events,
    );
    let out = render_and_drain(&mut engine, &mut output, &[1, 7, 24, 32, 64, 128]);
    // The open hard gate passes.
    assert!(out[0][20] > 0.9, "open gate did not pass: {}", out[0][20]);
    // Duck on while the detector is open: the mirrored curve attenuates to
    // its ratio-100 value (not the range floor, not unity).
    assert!(
        out[0][50] < 0.5 && out[0][50] > 0.1,
        "duck did not take the curve: {}",
        out[0][50]
    );
    // Duck off and the level below the threshold: the hard gate closes onto
    // the range floor.
    assert!(out[0][100] < 1e-4, "gate never closed: {}", out[0][100]);
    // Ratio 100 -> 2 leaves the hard gate for the expander curve: the
    // attenuation collapses from the floor to the curve's shallow value.
    assert!(
        out[0][170] > out[0][100] * 100.0,
        "ratio step had no effect: {} vs {}",
        out[0][100],
        out[0][170]
    );
    // The knee ramp fattens the curve inside its window: measurably more
    // attenuation at the same level.
    assert!(
        out[0][250] < out[0][170] - 0.002,
        "knee ramp had no effect: {} vs {}",
        out[0][170],
        out[0][250]
    );
}

#[test]
fn ducker_unlinks_channels_and_filters_before_triggering() {
    let settings = DuckerSettings {
        attack_ms: 0.0,
        release_ms: 10.0,
        hold_ms: 0.0,
        ..DuckerSettings::default()
    };
    let events = [
        (Ducker::SC_LINK, 64, ParamValue::Float(0.0), 0),
        (Ducker::SC_HPF_ENABLED, 128, ParamValue::Bool(true), 0),
    ];
    let main = vec![vec![0.5; 328]; 2];
    let (mut engine, _control, mut output) = rig64(
        Ducker::new(2),
        Ducker::parameters(DYN, settings).to_vec(),
        &main,
        Some(&[1.0, 0.0]),
        &events,
    );
    let out = render_and_drain(&mut engine, &mut output, &CHUNKS);
    // The loud left trigger initially ducks both channels. Unlinking lets
    // the right channel recover; high-pass rejection of DC frees the left.
    for channel in &out {
        assert!((channel[50] - 0.5 * db(-12.0)).abs() < 1e-6);
        assert!((channel[300] - 0.5).abs() < 1e-6);
    }
    assert!((out[0][100] - 0.5 * db(-12.0)).abs() < 1e-6);
    assert!((out[1][100] - 0.5).abs() < 1e-6);
}

#[test]
fn ducker_fixed_depth_automation_and_dry_paths_are_allocation_free() {
    fn check<S: ProcessingSample>() {
        let settings = DuckerSettings {
            attack_ms: 0.0,
            ..Default::default()
        };
        let main = vec![vec![0.5; 328], vec![-0.25; 328]];
        let events = [
            (Ducker::DEPTH, 64, ParamValue::Float(6.0), 32),
            (Ducker::BYPASS, 128, ParamValue::Bool(true), 0),
            (Ducker::SC_AUDITION, 160, ParamValue::Bool(true), 0),
            (Ducker::BYPASS, 192, ParamValue::Bool(false), 0),
            (Ducker::SC_AUDITION, 224, ParamValue::Bool(false), 0),
        ];
        for feed in [None, Some(0.03125), Some(1.0)] {
            let mono = [feed.unwrap_or(0.0)];
            let (mut engine, _control, mut output) = rig::<S, _>(
                Ducker::new(2),
                Ducker::parameters(DYN, settings).to_vec(),
                &main,
                feed.map(|_| &mono[..]),
                &events,
            );
            let out = render_and_drain(&mut engine, &mut output, &CHUNKS);
            if let Some(level) = feed {
                for (channel, input) in main.iter().enumerate() {
                    let samples = &out[channel];
                    assert!((samples[0] - input[0] * db(-12.0)).abs() < 1e-6);
                    assert!((samples[100] - input[100] * db(-6.0)).abs() < 1e-6);
                    assert_eq!(samples[180], input[180]);
                    assert!((samples[210] - level).abs() < 1e-6);
                    assert!((samples[300] - input[300] * db(-6.0)).abs() < 1e-6);
                }
            } else {
                // No self-trigger and no audition bleed, even with a loud main.
                assert_eq!(out, main);
            }
        }
    }
    check::<f32>();
    check::<f64>();
}

#[test]
fn expander_ratio_and_external_key_render_allocation_free() {
    fn check<S: ProcessingSample>() {
        let settings = ExpanderSettings {
            threshold_db: -20.0,
            attack_ms: 0.0,
            hold_ms: 0.0,
            release_ms: 0.0,
            knee_db: 0.0,
            ..Default::default()
        };
        let input = vec![vec![0.5; 328], vec![0.25; 328]];
        let events = [
            (Expander::RATIO, 64, ParamValue::Float(3.0), 32),
            (Expander::RATIO, 128, ParamValue::Float(20.0), 0),
            (Expander::RATIO, 192, ParamValue::Float(1.0), 0),
        ];
        let (mut engine, _control, mut output) = rig::<S, _>(
            Expander::new(2),
            Expander::parameters(DYN, settings).to_vec(),
            &input,
            Some(&[db(-30.0)]),
            &events,
        );
        let out = render_and_drain(&mut engine, &mut output, &CHUNKS);
        for (samples, original) in out.iter().zip(&input) {
            for (i, attenuation) in [(40, -10.0), (100, -20.0), (150, -24.0), (220, 0.0)] {
                assert!((samples[i] - original[i] * db(attenuation)).abs() < 1e-6);
            }
        }
    }
    check::<f32>();
    check::<f64>();
}

#[test]
fn delay_parameter_automation_renders_allocation_free_in_both_precisions() {
    fn check<S: ProcessingSample>() {
        let settings = DelaySettings {
            delay_ms: 4.0,
            feedback: 0.0,
            mix: 1.0,
            max_delay_ms: 100.0,
        };
        // Alternating impulses make the delay length visible in the parity of
        // the output; channel 1 is half of channel 0 to pin per-channel state.
        let mut input = vec![vec![0.0; 328], vec![0.0; 328]];
        for frame in (0..328).step_by(2) {
            input[0][frame] = 1.0;
            input[1][frame] = 0.5;
        }
        let events = [
            (Delay::DELAY, 64, ParamValue::Float(5.0), 16),
            (Delay::FEEDBACK, 128, ParamValue::Float(0.5), 32),
            (Delay::MIX, 240, ParamValue::Float(0.25), 32),
        ];
        let (mut engine, _control, mut output) = rig::<S, _>(
            Delay::new(2, settings, SR).unwrap(),
            Delay::parameters(DYN, settings).to_vec(),
            &input,
            None,
            &events,
        );
        let out = render_and_drain(&mut engine, &mut output, &CHUNKS);
        let close = |actual: f64, expected: f64| (actual - expected).abs() < 1e-4;
        // Initial 4 ms delay passes every other frame (channel 1 at half).
        assert!(
            close(out[0][50], 1.0),
            "initial delay missed: {}",
            out[0][50]
        );
        assert!(
            close(out[0][51], 0.0),
            "initial delay leaked: {}",
            out[0][51]
        );
        // The delay ramp crosses 4 -> 5 ms mid-block: frame 70 still reads 4
        // frames back while 71 already reads 5, so two impulses pass in a row
        // where a static 4 ms delay would leave frame 71 silent.
        assert!(close(out[0][70], 1.0), "delay ramp start: {}", out[0][70]);
        assert!(
            close(out[0][71], 1.0),
            "delay ramp did not take effect: {}",
            out[0][71]
        );
        assert!(
            close(out[0][72], 0.0),
            "delay ramp did not advance: {}",
            out[0][72]
        );
        // Feedback 0 -> 0.5 builds echoes: after the ramp the steady state is
        // 1/(1 - f^2) = 4/3 on odd frames and f/(1 - f^2) = 2/3 on even frames.
        assert!(close(out[0][120], 0.0) && close(out[0][121], 1.0));
        assert!(
            close(out[0][230], 2.0 / 3.0),
            "feedback steady state: {}",
            out[0][230]
        );
        assert!(
            close(out[0][231], 4.0 / 3.0),
            "feedback steady state: {}",
            out[0][231]
        );
        // Mix 1 -> 0.25 folds the dry input back in: even frames 0.75 + 0.25 *
        // 2/3 = 11/12, odd frames 0.25 * 4/3 = 1/3.
        assert!(
            close(out[0][239], 4.0 / 3.0),
            "mix changed too early: {}",
            out[0][239]
        );
        assert!(
            close(out[0][300], 11.0 / 12.0),
            "mix steady state: {}",
            out[0][300]
        );
        assert!(
            close(out[0][301], 1.0 / 3.0),
            "mix steady state: {}",
            out[0][301]
        );
        for frame in [50, 71, 121, 231, 300, 301] {
            assert!(
                close(out[1][frame], 0.5 * out[0][frame]),
                "channel 1 diverged at {frame}: {}",
                out[1][frame]
            );
        }
    }
    check::<f32>();
    check::<f64>();
}

#[test]
fn eq_band_ramps_and_enable_switch_render_allocation_free_in_both_precisions() {
    fn check<S: ProcessingSample>() {
        let settings = EqSettings {
            bands: vec![EqBand {
                frequency_hz: 125.0,
                gain_db: 12.0,
                q: 1.0,
                ..EqBand::default()
            }],
        };
        let amplitude = 0.25;
        let main: Vec<Vec<f64>> = (0..2)
            .map(|channel| {
                let scale = if channel == 0 { 1.0 } else { 0.5 };
                (0..328)
                    .map(|frame| {
                        scale
                            * amplitude
                            * (std::f64::consts::TAU * 125.0 * frame as f64 / SR).sin()
                    })
                    .collect()
            })
            .collect();
        let events = [
            (Eq::gain(0), 64, ParamValue::Float(-12.0), 64),
            (Eq::q(0), 128, ParamValue::Float(2.0), 32),
        ];
        let (eq, specs) = Eq::prepare(2, DYN, &settings).unwrap();
        let (mut engine, _control, mut output) = rig::<S, _>(eq, specs, &main, None, &events);
        let mut plans = engine.enable_plan_switching(1).unwrap();
        let out = render_and_drain(&mut engine, &mut output, &[1, 7, 64, 152]);
        let rms = |samples: &[f64], start: usize, end: usize| -> f64 {
            (samples[start..end]
                .iter()
                .map(|value| value * value)
                .sum::<f64>()
                / (end - start) as f64)
                .sqrt()
        };
        let input_rms = amplitude / 2.0_f64.sqrt();
        // +12 dB Bell at the 125 Hz input: steady-state gain 10^(12/20) before
        // the gain ramp starts.
        let boosted = rms(&out[0], 32, 64);
        let expected_boosted = input_rms * db(12.0);
        assert!(
            (boosted - expected_boosted).abs() < 0.01,
            "band boost missed: {boosted} vs {expected_boosted}"
        );
        // Gain ramp 64..128 and Q ramp 128..160: the band settles at -12 dB
        // (a Bell's center gain is independent of Q).
        let cut = rms(&out[0], 192, 224);
        let expected_cut = input_rms * db(-12.0);
        assert!(
            (cut - expected_cut).abs() < 0.01,
            "band cut missed: {cut} vs {expected_cut}"
        );
        assert!(
            (rms(&out[1], 192, 224) - 0.5 * cut).abs() < 0.01,
            "channel 1 diverged"
        );

        // Switch the band off through a fresh plan: `enabled` is part of the
        // layout/state fingerprint, so this is a plain publish (no reuse).
        let disabled = EqSettings {
            bands: vec![EqBand {
                enabled: false,
                ..settings.bands[0]
            }],
        };
        let (eq, specs) = Eq::prepare(2, DYN, &disabled).unwrap();
        let (candidate, _candidate_control, mut candidate_output) =
            rig_at_revision::<S, _>(eq, specs, &main, None, &[], REV + 1);
        plans
            .publish(PreparedPlan::new(candidate).unwrap())
            .unwrap();
        let after = render_and_drain(&mut engine, &mut candidate_output, &[8, 32, 64]);
        assert_eq!(plans.active_revision(), REV + 1);
        assert!(matches!(
            plans.poll_retired().unwrap().outcome(),
            RetireOutcome::Replaced { active_revision, .. } if active_revision == REV + 1
        ));
        // Disabled band: the fresh plan passes its input straight through.
        for (channel, (actual_channel, expected_channel)) in after.iter().zip(&main).enumerate() {
            for (frame, (&actual, &expected)) in
                actual_channel.iter().zip(expected_channel).enumerate()
            {
                assert!(
                    (actual - expected).abs() < 1e-6,
                    "disabled band filtered channel {channel} frame {frame}: \
                     {actual} vs {expected}"
                );
            }
        }
    }
    check::<f32>();
    check::<f64>();
}
