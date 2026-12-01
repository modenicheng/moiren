//! Seeded arrival jitter, sustained drift and native stall models for the
//! explicit-target boundaries.
//!
//! Every "random" lateness is drawn from a per-case LCG, so a failure
//! reproduces from its seed alone. The models drive the production servo, FIR
//! and carriers from the test thread. They are deterministic software models,
//! not native qualification: nothing here measures device timing or physical
//! latency, and a zero-loss case is only as good as its declared bounds.
use super::*;

/// Test-only uniform lateness in native frames.
struct LateDraws {
    state: u64,
    max_late: u128,
}

impl LateDraws {
    fn new(seed: u64, max_late: usize) -> Self {
        Self {
            state: seed
                .wrapping_mul(0x9E37_79B9_7F4A_7C15)
                .wrapping_add(0x1234_5678_9ABC_DEF0),
            max_late: max_late as u128,
        }
    }

    fn late(&mut self) -> u128 {
        self.state = self
            .state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        u128::from(self.state ^ (self.state >> 31)) % (self.max_late + 1)
    }
}

/// A run of whole packets a side stops delivering for.
#[derive(Debug, Clone, Copy)]
struct Stall {
    first: usize,
    count: usize,
    /// A late worker collects every withheld packet back-to-back with the
    /// first on-time one (`pcm_worker` drains all ready slots in order). A
    /// device-paced consumer that fell behind does not back-order its reads:
    /// it resumes its own cadence and the withheld reads never happen.
    catch_up: bool,
}

/// Native packet cadence: packet `k` is due `phase + k * packet` native
/// frames after origin, plus one drawn lateness.
struct PacketClock {
    packet: u128,
    phase: u128,
    late: LateDraws,
    stall: Option<Stall>,
    next: Option<(u128, u128)>,
}

impl PacketClock {
    fn new(packet: usize, phase: usize, max_late: usize, seed: u64) -> Self {
        let mut clock = Self {
            packet: packet as u128,
            phase: phase as u128,
            late: LateDraws::new(seed, max_late),
            stall: None,
            next: None,
        };
        clock.advance();
        clock
    }

    fn nominal(&self, index: u128) -> u128 {
        self.phase + index * self.packet
    }

    fn advance(&mut self) {
        let index = self.next.map_or(0, |(index, _)| index + 1);
        let arrival = match self.stall {
            Some(Stall {
                first,
                count,
                catch_up,
            }) if index >= first as u128 && index < (first + count) as u128 => {
                if catch_up {
                    self.nominal((first + count) as u128)
                } else {
                    u128::MAX
                }
            }
            _ => self.nominal(index) + self.late.late(),
        };
        self.next = Some((index, arrival));
    }

    /// Packets whose arrival is at or before `now`; each counts once. A packet
    /// withheld by a non-catching-up stall never arrives and must not block
    /// the cadence behind it.
    fn due(&mut self, now: u128) -> usize {
        let mut due = 0;
        loop {
            match self.next {
                Some((_, u128::MAX)) => self.advance(),
                Some((_, arrival)) if arrival <= now => {
                    due += 1;
                    self.advance();
                }
                _ => break,
            }
        }
        due
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Model {
    rate: u32,
    block: usize,
    packet: usize,
    /// Total queued native content both boundaries prime and servo at.
    target: usize,
    capacity: usize,
}

impl Model {
    /// The single-wake admission: one worst corrected Engine transfer, the
    /// FIR residual, and one whole declared delivery gap (`packet + late`).
    /// The provider's `prepare_budget` reserves the same gap; its recovery
    /// burst adds Engine demand on top, which this model does not drive.
    fn single_wake(rate: u32, block: usize, packet: usize, late: usize) -> Self {
        let transfer = drift_transfer(block, rate).unwrap();
        Self {
            rate,
            block,
            packet,
            target: transfer + SRC_HEADROOM_FRAMES + packet + late,
            capacity: 4800,
        }
    }

    fn transfer(&self) -> usize {
        drift_transfer(self.block, self.rate).unwrap()
    }

    /// Native frames one Engine callback spans at this rate.
    fn block_native(&self) -> u128 {
        self.block as u128 * u128::from(crate::NATIVE_SAMPLE_RATE) / u128::from(self.rate)
    }

    fn excursion(&self, late: usize) -> usize {
        self.packet + self.transfer() + SRC_HEADROOM_FRAMES + late
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Outcome {
    /// Engine-side starvation of the playback boundary.
    playback_xruns: u64,
    /// Engine-side drop-new overflow of the microphone boundary.
    microphone_xruns: u64,
    /// Exact-zero playback edges: the initial prime plus every re-prime.
    playback_soft: u64,
    /// Largest servo correction either boundary applied, in thousandths of a
    /// ppm. Must stay inside the correction authority.
    max_abs_milli_ppm: i32,
    /// Producer packets the playback carrier could not take whole. In
    /// production this is a carrier drop with a full epoch re-handshake.
    carrier_overflow: u32,
    /// Native microphone reads shorter than one packet: a silent tail in
    /// production, counted there as silence frames.
    silent_packets: u32,
    /// Native packets each side delivered; a denominator for the loss counts.
    produced_packets: u32,
    consumed_packets: u32,
    max_playback_excursion: usize,
    max_microphone_excursion: usize,
}

#[derive(Default)]
struct Trace {
    outcome: Outcome,
    playback_levels: Vec<u32>,
    microphone_levels: Vec<u32>,
    playback_xruns: Vec<u64>,
    microphone_xruns: Vec<u64>,
    /// Per callback: did any native microphone read come up short?
    silent: Vec<bool>,
}

impl Trace {
    /// Index of the last callback that lost anything, if any.
    fn last_loss(&self) -> Option<usize> {
        self.playback_xruns
            .iter()
            .zip(&self.microphone_xruns)
            .zip(&self.silent)
            .rposition(|((playback, microphone), silent)| playback + microphone > 0 || *silent)
    }

    fn mean_level(&self, levels: &[u32]) -> f64 {
        levels.iter().map(|&level| f64::from(level)).sum::<f64>() / levels.len() as f64
    }
}

fn run(
    model: Model,
    max_late: usize,
    ppm: i64,
    seed: u64,
    callbacks: usize,
    producer_stall: Option<Stall>,
    consumer_stall: Option<Stall>,
) -> Trace {
    let Model {
        rate,
        block,
        packet,
        target,
        capacity,
    } = model;
    let (mut producer, reader) = audio_bridge(2, capacity, BUDGET).unwrap();
    let (mut writer, mut consumer) = audio_bridge(2, capacity, BUDGET).unwrap();
    let content = pcm(capacity);
    // Both carriers start at the modelled content target, like the provider's
    // prime, so the first callback is not a startup transient.
    producer
        .write_interleaved_exact(&content[..target * 2])
        .unwrap();
    writer
        .write_interleaved_exact(&content[..target * 2])
        .unwrap();
    let playback_probe = Arc::new(BoundaryProbe::default());
    let microphone_probe = Arc::new(BoundaryProbe::default());
    let mut source = VirtualPlaybackSource::new(reader, 2, block, rate, BUDGET)
        .unwrap()
        .with_clock_drift_target(target)
        .unwrap()
        .with_probe(playback_probe.clone());
    let mut sink = VirtualMicrophoneSink::new(writer, 2, block, rate, BUDGET)
        .unwrap()
        .with_clock_drift_target(target)
        .unwrap()
        .with_probe(microphone_probe.clone());
    let mut buffer = CallbackBuffer::<f32>::new(block, rate);
    let mut producer_clock = PacketClock::new(packet, 0, max_late, seed);
    producer_clock.stall = producer_stall;
    // The native microphone client runs on its own phase and lateness draws.
    let mut consumer_clock = PacketClock::new(packet, packet / 2, max_late, seed ^ 0x5EED_5EED);
    consumer_clock.stall = consumer_stall;
    let mut native_time = 0_u128;
    let denominator = u128::from(rate) * 1_000_000;
    let mut scratch = vec![0.0; packet * 2];
    let mut trace = Trace::default();
    for _ in 0..callbacks {
        // Native completions due before this Engine wake.
        let now = native_time / denominator;
        for _ in 0..producer_clock.due(now) {
            let report = producer.write_interleaved(&content[..packet * 2]).unwrap();
            trace.outcome.produced_packets += 1;
            if report.transferred_frames != packet {
                trace.outcome.carrier_overflow += 1;
            }
        }
        let mut silent = false;
        for _ in 0..consumer_clock.due(now) {
            let report = consumer.read_interleaved(&mut scratch).unwrap();
            trace.outcome.consumed_packets += 1;
            silent |= report.transferred_frames < packet;
        }
        trace.silent.push(silent);
        if silent {
            trace.outcome.silent_packets += 1;
        }
        let playback =
            crate::test_allocation::assert_allocates_nothing(|| buffer.read_source(&mut source));
        let microphone =
            crate::test_allocation::assert_allocates_nothing(|| buffer.write_sink(&mut sink));
        let playback_sample = playback_probe.snapshot();
        let microphone_sample = microphone_probe.snapshot();
        let outcome = &mut trace.outcome;
        outcome.playback_xruns += playback.xruns;
        outcome.microphone_xruns += microphone.xruns;
        outcome.playback_soft = playback_sample.soft_events;
        for milli_ppm in [
            playback_sample.applied_milli_ppm,
            microphone_sample.applied_milli_ppm,
        ] {
            outcome.max_abs_milli_ppm = outcome.max_abs_milli_ppm.max(milli_ppm.abs());
        }
        outcome.max_playback_excursion = outcome
            .max_playback_excursion
            .max((playback_sample.level_frames as usize).abs_diff(target));
        outcome.max_microphone_excursion = outcome
            .max_microphone_excursion
            .max((microphone_sample.level_frames as usize).abs_diff(target));
        trace.playback_levels.push(playback_sample.level_frames);
        trace.microphone_levels.push(microphone_sample.level_frames);
        trace.playback_xruns.push(playback.xruns);
        trace.microphone_xruns.push(microphone.xruns);
        native_time += block as u128 * 48_000 * (1_000_000 + ppm) as u128;
    }
    trace
}

fn assert_no_loss(trace: &Trace, context: &str) {
    let outcome = trace.outcome;
    assert_eq!(outcome.carrier_overflow, 0, "{context}: carrier overflow");
    assert_eq!(
        outcome.silent_packets, 0,
        "{context}: silent microphone callback"
    );
    assert_eq!(outcome.playback_xruns, 0, "{context}: playback xrun");
    assert_eq!(outcome.microphone_xruns, 0, "{context}: microphone xrun");
    assert_eq!(
        outcome.playback_soft, SRC_HEADROOM_FRAMES as u64,
        "{context}: only the initial prime may mute"
    );
}

/// Every loss stays counted: a starved or overflowed callback reports at most
/// one xrun on that boundary, the carrier never overflows silently, and the
/// servo never exceeds its correction authority.
fn assert_counted(trace: &Trace, context: &str) {
    let outcome = trace.outcome;
    assert!(
        outcome.max_abs_milli_ppm <= 2_000_000,
        "{context}: correction {} exceeds the authority",
        outcome.max_abs_milli_ppm
    );
    assert!(
        trace.playback_xruns.iter().all(|&xruns| xruns <= 1),
        "{context}: playback double-counted an xrun"
    );
    assert!(
        trace.microphone_xruns.iter().all(|&xruns| xruns <= 1),
        "{context}: microphone double-counted an xrun"
    );
    assert_eq!(outcome.carrier_overflow, 0, "{context}: carrier overflow");
}

/// After the disturbance nothing more is lost, the level never exceeds the
/// modelled bound, and it drains back toward target. The proportional servo
/// integrates slowly (at most 2000 ppm, about 98 native frames per second),
/// so the model asserts the direction of the drain, not its completion.
fn assert_drains_back(trace: &Trace, levels: &[u32], bound: usize, context: &str) {
    let callbacks = levels.len();
    if let Some(index) = trace.last_loss() {
        assert!(
            callbacks - index > 64,
            "{context}: loss continued until callback {index} of {callbacks}"
        );
    }
    let peak = (*levels[callbacks / 2..].iter().max().unwrap()) as usize;
    assert!(
        peak <= bound,
        "{context}: level {peak} exceeds the modelled bound {bound}"
    );
    let tail_mean = trace.mean_level(&levels[callbacks - 64..]);
    assert!(
        (tail_mean as usize) < peak,
        "{context}: level {tail_mean} did not drain from the peak {peak}"
    );
}

/// Lateness up to the declared gap (one packet plus the bound) never costs a
/// frame on either boundary, whatever the seed, rate, block or packet shape,
/// and every level stays inside the modelled excursion. The provider admits
/// exactly this gap through `prepare_budget`; this pins the dynamics to it.
#[test]
fn seeded_lateness_within_the_declared_gap_never_starves_or_overflows() {
    for rate in [44_100, 48_000] {
        for block in [64, 256] {
            for packet in [64, 240, 480] {
                for late in [0, 96, packet] {
                    for ppm in [-200, 200] {
                        for seed in [1, 2] {
                            let model = Model::single_wake(rate, block, packet, late);
                            let trace = run(model, late, ppm, seed, 256, None, None);
                            let context = format!(
                                "rate={rate} block={block} packet={packet} late={late} \
                                 ppm={ppm} seed={seed}"
                            );
                            assert_no_loss(&trace, &context);
                            let excursion = model.excursion(late);
                            assert!(
                                trace.outcome.max_playback_excursion <= excursion,
                                "{context}: playback excursion {} > {excursion}",
                                trace.outcome.max_playback_excursion
                            );
                            assert!(
                                trace.outcome.max_microphone_excursion <= excursion,
                                "{context}: microphone excursion {} > {excursion}",
                                trace.outcome.max_microphone_excursion
                            );
                        }
                    }
                }
            }
        }
    }
}

/// One packet more lateness than the declared gap must show up as counted
/// loss rather than as silence or an unbounded level. The microphone client
/// is at most one packet late against its own cadence, so its content only
/// ever grows: never a silent callback on that side.
#[test]
fn lateness_beyond_the_declared_gap_is_counted() {
    for seed in [1, 2, 3] {
        let (rate, block, packet) = (48_000, 128, 480);
        // Admit no lateness, then draw up to two packets late.
        let model = Model::single_wake(rate, block, packet, 0);
        let trace = run(model, 2 * packet, 0, seed, 512, None, None);
        let context = format!("seed={seed}");
        assert_counted(&trace, &context);
        let outcome = trace.outcome;
        assert!(outcome.produced_packets > 0);
        assert!(
            outcome.playback_xruns > 0,
            "{context}: unadmitted lateness produced no counted playback loss"
        );
        assert_eq!(outcome.silent_packets, 0, "{context}");
        assert_eq!(outcome.microphone_xruns, 0, "{context}");
    }
}

/// Sustained clock deficits move both levels in the tracking direction, with
/// playback rising and microphone content falling as the native clock runs
/// faster. Within a realistic deficit envelope nothing is lost; at the
/// correction authority limit the boundary can no longer hold its level and
/// whatever loss remains is counted, never silent and never an overflow.
///
/// The proportional servo integrates slowly against a whole-packet sawtooth,
/// so the model asserts the direction of the settled means across deficits,
/// not their distance from the target; the long-run sign of the applied
/// correction is pinned by `explicit_content_targets_track_sustained_clock_
/// deficits_in_both_directions`.
#[test]
fn sustained_drift_moves_both_levels_monotonically_and_counts_loss_at_the_authority_limit() {
    let (rate, block, packet, late) = (48_000, 128, 480, 0);
    let model = Model::single_wake(rate, block, packet, late);
    let mut previous: Option<(f64, f64)> = None;
    for ppm in [-2000, -1000, -500, -200, 0, 200, 500, 1000, 2000] {
        let trace = run(model, late, ppm, 7, 3000, None, None);
        let context = format!("ppm={ppm}");
        assert_counted(&trace, &context);
        let playback = trace.mean_level(&trace.playback_levels[1000..]);
        let microphone = trace.mean_level(&trace.microphone_levels[1000..]);
        if let Some((previous_playback, previous_microphone)) = previous {
            assert!(
                playback > previous_playback,
                "{context}: playback mean {playback} did not rise above {previous_playback}"
            );
            assert!(
                microphone < previous_microphone,
                "{context}: microphone mean {microphone} did not fall below {previous_microphone}"
            );
        }
        previous = Some((playback, microphone));
        if ppm.abs() <= 1000 {
            assert_no_loss(&trace, &context);
        }
    }
    // At the authority limit the level can no longer be held. Playback
    // starvation is re-prime-paced and shows quickly; microphone content only
    // descends to the clamp level at the servo's slow pace, so the silent
    // tail takes longer to appear. Both must be counted when they do.
    let starved = run(model, late, -2000, 7, 3000, None, None);
    assert!(
        starved.outcome.playback_xruns > 0,
        "a native clock 2000 ppm slow must starve the playback boundary"
    );
    assert_counted(&starved, "ppm=-2000");
    let silenced = run(model, late, 2000, 7, 20_000, None, None);
    assert!(
        silenced.outcome.silent_packets > 0,
        "a native clock 2000 ppm fast must eventually silence the microphone"
    );
    assert_counted(&silenced, "ppm=2000");
}

/// A native playback stall drains the carrier; a late worker then collects
/// the withheld packets back-to-back. A stall shorter than one transfer never
/// starves. A longer one costs at most one counted xrun per starved callback
/// (bounded by the stall plus the re-prime reserve), the burst must fit the
/// carrier without a drop (a drop is a full re-handshake in production), and
/// the stale content the burst leaves above target drains back through the
/// servo without further loss.
#[test]
fn playback_stall_catch_up_is_counted_fits_the_carrier_and_drains_back() {
    let (rate, block) = (48_000, 128);
    let late = 0;
    let mut starved_cases = 0;
    for packet in [64, 240, 480] {
        for stall_packets in [1, 2, 4, 8] {
            let model = Model::single_wake(rate, block, packet, late);
            let callbacks = 400;
            let stall = Stall {
                first: 40,
                count: stall_packets,
                catch_up: true,
            };
            let trace = run(model, late, 0, 1, callbacks, Some(stall), None);
            let context = format!("packet={packet} stall_packets={stall_packets}");
            assert_counted(&trace, &context);
            let outcome = trace.outcome;
            assert_eq!(outcome.silent_packets, 0, "{context}");
            assert_eq!(outcome.microphone_xruns, 0, "{context}");
            // The released run plus the packet that releases it must fit whole.
            assert!(
                (stall_packets + 1) * packet <= model.capacity,
                "{context}: model cannot represent the burst"
            );
            let stall_frames = stall_packets * packet;
            if stall_frames <= model.transfer() {
                assert_eq!(outcome.playback_xruns, 0, "{context}: within one transfer");
                continue;
            }
            let stall_callbacks = stall_frames as u128 / model.block_native() + 1;
            let reserve_callbacks = model.target as u128 / model.block_native() + 1;
            if outcome.playback_xruns > 0 {
                starved_cases += 1;
                assert!(
                    u128::from(outcome.playback_xruns) <= stall_callbacks + reserve_callbacks,
                    "{context}: {} xruns exceed the stall {stall_callbacks} plus reserve {reserve_callbacks}",
                    outcome.playback_xruns
                );
            }
            // The burst can leave at most its own frames above target.
            let bound = model.target + (stall_packets + 1) * packet;
            assert_drains_back(&trace, &trace.playback_levels, bound, &context);
        }
    }
    assert!(starved_cases >= 2, "the counting path was never exercised");
}

/// A native microphone client that stops reading lets the content grow. It
/// never back-orders its reads, so a stall the carrier can absorb costs
/// nothing; a longer one is drop-new on the Engine side (one counted xrun
/// per overflowed callback, no reset request). Either way the content left
/// above target drains back through the servo without any silent packet.
#[test]
fn microphone_consumer_stall_is_absorbed_or_dropped_new_and_drains_back() {
    let (rate, block, packet) = (48_000, 128, 480);
    let late = 0;
    let model = Model::single_wake(rate, block, packet, late);
    let mut dropped_cases = 0;
    for stall_packets in [4, 8, 16] {
        let callbacks = 400;
        let stall = Stall {
            first: 40,
            count: stall_packets,
            catch_up: false,
        };
        let trace = run(model, late, 0, 1, callbacks, None, Some(stall));
        let context = format!("stall_packets={stall_packets}");
        assert_counted(&trace, &context);
        let outcome = trace.outcome;
        assert_eq!(outcome.playback_xruns, 0, "{context}");
        assert_eq!(outcome.silent_packets, 0, "{context}");
        let stall_frames = stall_packets * packet;
        if model.target + stall_frames + packet <= model.capacity {
            assert_eq!(outcome.microphone_xruns, 0, "{context}: within capacity");
        } else {
            dropped_cases += 1;
            assert!(outcome.microphone_xruns > 0, "{context}: expected drop-new");
        }
        // Without drop-new the content would grow by the whole stall; with
        // it, the carrier is the bound.
        let bound = (model.target + stall_frames + packet).min(model.capacity);
        assert_drains_back(&trace, &trace.microphone_levels, bound, &context);
    }
    assert!(dropped_cases >= 1, "the drop-new path was never exercised");
}
