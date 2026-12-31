//! External-only, fixed-depth ducking. The trigger selects a target; the
//! distance above threshold never changes it (unlike the Gate's Duck mode).
use super::super::{ProcessContext, ProcessorError, RtProcessor};
use super::MAX_CHANNELS;
use super::dynamics::{
    DynamicsPublishers, DynamicsSignals, PointDomain, PointPublisher, constant_ramp_values,
    db_to_gain, float_specs, resolve_bool, resolve_float, sanitize_sample_rate,
    validate_sidechain_io,
};
use super::sidechain::{
    FREQUENCY_RANGE, SidechainConditioner, SidechainFrame, SidechainParamIds, SidechainSettings,
    SidechainSource, decode_sidechain_controls, linked_amplitude,
};
use crate::{
    buffer::{AudioBlock, FrameIo, PreparedIo, ProcessIo},
    control::{FloatRamp, ParamDomain, ParamSpec, ProcessParameters},
    sample::ProcessingSample,
};
use moiren_core::protocol::{ParamValue, ParameterId, ParameterKey, ProcessorId};
use moiren_signal::{ErasedBinding, LatestValue, PreparedPublisher, PublisherHandle};

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DuckerSettings {
    pub threshold_db: f64,
    /// Positive magnitude of the attenuation in dB.
    pub depth_db: f64,
    pub attack_ms: f64,
    pub hold_ms: f64,
    pub release_ms: f64,
    pub hysteresis_db: f64,
    pub bypass: bool,
    pub sidechain: SidechainSettings,
}

impl Default for DuckerSettings {
    fn default() -> Self {
        Self {
            threshold_db: -32.0,
            attack_ms: 20.0,
            release_ms: 500.0,
            hold_ms: 250.0,
            depth_db: 12.0,
            hysteresis_db: 3.0,
            bypass: false,
            sidechain: SidechainSettings {
                source: SidechainSource::External,
                ..Default::default()
            },
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Envelope {
    active: bool,
    quiet_frames: u64,
    amount: f64,
}

#[derive(Clone, Copy)]
struct Timing {
    on: f64,
    off: f64,
    hold_frames: u64,
    attack_step: f64,
    release_step: f64,
}

impl Timing {
    fn new([threshold, attack, release, hold, hysteresis]: [f64; 5], rate: f64) -> Self {
        let step = |ms: f64| 1.0 / (ms * rate / 1000.0).max(1.0);
        Self {
            on: db_to_gain(threshold),
            off: db_to_gain(threshold - hysteresis),
            hold_frames: (hold * rate / 1000.0).ceil() as u64,
            attack_step: step(attack),
            release_step: step(release),
        }
    }
}

impl Envelope {
    /// Hold starts on the first sample below the lower threshold. Retriggering
    /// during release reverses the ramp from its current position, not zero.
    fn advance(&mut self, peak: f64, timing: &Timing) -> f64 {
        let trigger = if self.active { timing.off } else { timing.on };
        if peak >= trigger {
            self.active = true;
            self.quiet_frames = 0;
        } else if self.active {
            if self.quiet_frames < timing.hold_frames {
                self.quiet_frames += 1;
            } else {
                self.active = false;
            }
        }
        self.amount = if self.active {
            (self.amount + timing.attack_step).min(1.0)
        } else {
            (self.amount - timing.release_step).max(0.0)
        };
        self.amount
    }
}

pub struct Ducker {
    envelopes: Box<[Envelope]>,
    conditioner: SidechainConditioner,
    side_frame: Box<[f64]>,
    linked: bool,
    reduction_db: f64,
    signal: Option<DynamicsSignals>,
    detector: Option<PublisherHandle<LatestValue<f32>>>,
    block_peak: f64,
}

impl Ducker {
    pub(crate) fn with_point(mut self, publisher: Option<PointPublisher>) -> Self {
        DynamicsSignals::attach_point(&mut self.signal, publisher);
        self
    }

    pub const THRESHOLD: ParameterId = ParameterId(0);
    pub const DEPTH: ParameterId = ParameterId(1);
    pub const ATTACK: ParameterId = ParameterId(2);
    pub const HOLD: ParameterId = ParameterId(3);
    pub const RELEASE: ParameterId = ParameterId(4);
    pub const HYSTERESIS: ParameterId = ParameterId(5);
    pub const BYPASS: ParameterId = ParameterId(6);
    pub const SC_AUDITION: ParameterId = ParameterId(7);
    pub const SC_HPF_ENABLED: ParameterId = ParameterId(8);
    pub const SC_HPF_FREQ: ParameterId = ParameterId(9);
    pub const SC_LPF_ENABLED: ParameterId = ParameterId(10);
    pub const SC_LPF_FREQ: ParameterId = ParameterId(11);
    pub const SC_LINK: ParameterId = ParameterId(12);
    /// Retain the shared source schema, but reject Auto and Internal.
    pub const SC_SOURCE: ParameterId = ParameterId(13);
    const SIDECHAIN_IDS: SidechainParamIds = SidechainParamIds {
        source: Self::SC_SOURCE,
        audition: Self::SC_AUDITION,
        hpf_enabled: Self::SC_HPF_ENABLED,
        hpf_freq: Self::SC_HPF_FREQ,
        lpf_enabled: Self::SC_LPF_ENABLED,
        lpf_freq: Self::SC_LPF_FREQ,
        link: Self::SC_LINK,
    };

    const DOMAINS: [(f64, f64); 6] = [
        (-80.0, 0.0),
        (0.0, 60.0),
        (0.0, 500.0),
        (0.0, 3000.0),
        (10.0, 5000.0),
        (0.0, 24.0),
    ];

    pub fn new(channels: usize) -> Self {
        assert!((1..=MAX_CHANNELS).contains(&channels));
        Self {
            envelopes: vec![Envelope::default(); channels].into_boxed_slice(),
            conditioner: SidechainConditioner::new(channels, 0.0),
            side_frame: vec![0.0; MAX_CHANNELS].into_boxed_slice(),
            linked: true,
            reduction_db: 0.0,
            signal: None,
            detector: None,
            block_peak: 0.0,
        }
    }

    pub(crate) fn with_signals(
        mut self,
        publishers: DynamicsPublishers,
        detector: PreparedPublisher<LatestValue<f32>>,
    ) -> Self {
        self.detector = Some(detector.handle());
        self.signal = Some(DynamicsSignals::with_detector_level(publishers, detector));
        self
    }

    pub fn parameters(id: ProcessorId, settings: DuckerSettings) -> [ParamSpec; 14] {
        let floats = float_specs(
            id,
            &Self::DOMAINS,
            [
                settings.threshold_db,
                settings.depth_db,
                settings.attack_ms,
                settings.hold_ms,
                settings.release_ms,
                settings.hysteresis_db,
            ],
        );
        let spec = |parameter, domain, initial| ParamSpec {
            key: ParameterKey {
                processor: id,
                parameter,
            },
            domain,
            initial,
        };
        let boolean = |key, value| spec(key, ParamDomain::Bool, ParamValue::Bool(value));
        let (min, max) = FREQUENCY_RANGE;
        let frequency = |key, value| {
            spec(
                key,
                ParamDomain::Float { min, max },
                ParamValue::Float(value),
            )
        };
        let side = settings.sidechain;
        let external = SidechainSource::External.to_int();
        let rest = [
            boolean(Self::BYPASS, settings.bypass),
            boolean(Self::SC_AUDITION, side.audition),
            boolean(Self::SC_HPF_ENABLED, side.hpf_enabled),
            frequency(Self::SC_HPF_FREQ, side.hpf_freq_hz),
            boolean(Self::SC_LPF_ENABLED, side.lpf_enabled),
            frequency(Self::SC_LPF_FREQ, side.lpf_freq_hz),
            spec(
                Self::SC_LINK,
                ParamDomain::Float { min: 0.0, max: 1.0 },
                ParamValue::Float(side.stereo_link),
            ),
            spec(
                Self::SC_SOURCE,
                ParamDomain::Int {
                    min: external,
                    max: external,
                },
                ParamValue::Int(side.source.to_int()),
            ),
        ];
        std::array::from_fn(|index| {
            if index < floats.len() {
                floats[index]
            } else {
                rest[index - floats.len()]
            }
        })
    }

    pub fn prepare(
        channels: usize,
        id: ProcessorId,
        settings: DuckerSettings,
    ) -> Result<(Self, Vec<ParamSpec>), ProcessorError> {
        if !(1..=MAX_CHANNELS).contains(&channels) {
            return Err(ProcessorError::InvalidIo);
        }
        if !settings.sidechain.valid() || settings.sidechain.source != SidechainSource::External {
            return Err(ProcessorError::InvalidParameterDomain);
        }
        Ok((Self::new(channels), Self::parameters(id, settings).to_vec()))
    }

    pub(crate) fn resolve_settings(
        settings: DuckerSettings,
        mut intent: impl FnMut(ParameterId, ParamValue) -> ParamValue,
    ) -> DuckerSettings {
        let side = settings.sidechain;
        DuckerSettings {
            threshold_db: resolve_float(&mut intent, Self::THRESHOLD, settings.threshold_db),
            attack_ms: resolve_float(&mut intent, Self::ATTACK, settings.attack_ms),
            release_ms: resolve_float(&mut intent, Self::RELEASE, settings.release_ms),
            hold_ms: resolve_float(&mut intent, Self::HOLD, settings.hold_ms),
            depth_db: resolve_float(&mut intent, Self::DEPTH, settings.depth_db),
            hysteresis_db: resolve_float(&mut intent, Self::HYSTERESIS, settings.hysteresis_db),
            bypass: resolve_bool(&mut intent, Self::BYPASS, settings.bypass),
            sidechain: SidechainSettings {
                source: SidechainSource::External,
                audition: resolve_bool(&mut intent, Self::SC_AUDITION, side.audition),
                hpf_enabled: resolve_bool(&mut intent, Self::SC_HPF_ENABLED, side.hpf_enabled),
                hpf_freq_hz: resolve_float(&mut intent, Self::SC_HPF_FREQ, side.hpf_freq_hz),
                lpf_enabled: resolve_bool(&mut intent, Self::SC_LPF_ENABLED, side.lpf_enabled),
                lpf_freq_hz: resolve_float(&mut intent, Self::SC_LPF_FREQ, side.lpf_freq_hz),
                stereo_link: resolve_float(&mut intent, Self::SC_LINK, side.stereo_link),
            },
        }
    }

    fn process_linked<S: ProcessingSample, Io: FrameIo<S>>(
        &mut self,
        io: &mut Io,
        feed: Option<AudioBlock<'_, S>>,
        ramps: [FloatRamp; 9],
        switches: [bool; 4],
        rate: f64,
    ) {
        let [bypass, audition, hpf_enabled, lpf_enabled] = switches;
        self.block_peak = 0.0;
        self.conditioner.set_sample_rate(rate);
        let mut point = self.signal.as_mut().and_then(DynamicsSignals::block);
        let channels = io.channel_count();
        let width = feed.as_ref().map_or(0, |block| block.channel_count());
        let dry = bypass || feed.is_none();
        if dry {
            self.envelopes.fill(Envelope::default());
            self.reduction_db = 0.0;
        }
        // Audit 05-k1: completed ramps hoist out of the frame loop. A
        // completed `FloatRamp::sample` returns the bare target, so the
        // constants built here are bit-identical to the per-frame values;
        // one active ramp keeps the per-frame path below. Dry frames never
        // consume the envelope constants (the baseline built none), so the
        // live path still defers `Timing` to a non-dry frame.
        let hoisted = constant_ramp_values(&ramps).map(|values| {
            let [
                threshold,
                attack,
                release,
                hold,
                depth,
                hysteresis,
                hpf_freq_hz,
                lpf_freq_hz,
                link,
            ] = values;
            (
                Timing::new([threshold, attack, release, hold, hysteresis], rate),
                depth,
                link,
                hpf_freq_hz,
                lpf_freq_hz,
            )
        });
        for frame in 0..io.frames() {
            if let Some(feed) = &feed {
                for (channel, sample) in self.side_frame[..width].iter_mut().enumerate() {
                    *sample = feed.channel(channel)[frame].to_f64();
                }
            }
            let (hpf_freq_hz, lpf_freq_hz, timing, depth, link);
            if let Some((block_timing, block_depth, block_link, block_hpf, block_lpf)) = hoisted {
                hpf_freq_hz = block_hpf;
                lpf_freq_hz = block_lpf;
                timing = block_timing;
                depth = block_depth;
                link = block_link;
            } else {
                let [
                    threshold,
                    attack,
                    release,
                    hold,
                    sampled_depth,
                    hysteresis,
                    sampled_hpf,
                    sampled_lpf,
                    sampled_link,
                ] = ramps.map(|r| r.sample(frame));
                hpf_freq_hz = sampled_hpf;
                lpf_freq_hz = sampled_lpf;
                // Dry frames never read these; they are still assigned so the
                // binding is always initialized (the dry path returns below).
                timing = Timing::new([threshold, attack, release, hold, hysteresis], rate);
                depth = sampled_depth;
                link = sampled_link;
            }
            // External-only selection never consults the main samples.
            let sc = self.conditioner.frame(
                &[],
                feed.as_ref().map(|_| &self.side_frame[..width]),
                SidechainFrame {
                    source: SidechainSource::External,
                    audition: audition && !dry,
                    hpf_enabled,
                    hpf_freq_hz,
                    lpf_enabled,
                    lpf_freq_hz,
                },
            );
            let samples = &sc.samples[..channels];
            let peak = samples.iter().fold(0.0_f64, |max, x| max.max(x.abs()));
            self.block_peak = self.block_peak.max(peak);
            if dry {
                for channel in 0..channels {
                    io.write(channel, frame, S::from_f64(io.read(channel, frame)));
                }
                continue;
            }
            if self.linked && link < 1.0 {
                let seed = self.envelopes[0];
                self.envelopes.fill(seed);
            }
            self.linked = link >= 1.0;
            self.reduction_db = 0.0;
            let mut gain = 1.0;
            for (channel, &sample) in samples.iter().enumerate() {
                if !self.linked || channel == 0 {
                    let level = linked_amplitude(sample.abs(), peak, link);
                    let reduction = self.envelopes[channel].advance(level, &timing) * depth;
                    if let Some(point) = point.as_deref_mut() {
                        point.observe(level, reduction, 0., 0.);
                    }
                    self.reduction_db = self.reduction_db.max(reduction);
                    gain = if reduction == 0.0 {
                        1.0
                    } else {
                        db_to_gain(-reduction)
                    };
                }
                let mut out = io.read(channel, frame) * gain;
                if sc.audition_mix > 0.0 {
                    out = (1.0 - sc.audition_mix) * out + sc.audition_mix * sample;
                }
                io.write(channel, frame, S::from_f64(out));
            }
        }
    }
}

impl<S: ProcessingSample> RtProcessor<S> for Ducker {
    fn signal_bindings(&self) -> &[ErasedBinding] {
        DynamicsSignals::bindings(&self.signal)
    }

    fn validate_io(&self, io: &PreparedIo) -> Result<(), ProcessorError> {
        validate_sidechain_io(io)?;
        if io.input_channels(0) != Some(self.envelopes.len()) {
            return Err(ProcessorError::InvalidIo);
        }
        Ok(())
    }

    fn supports_dynamic_sidechain_io(&self) -> bool {
        true
    }

    fn validate_parameters(&self, params: ProcessParameters<'_>) -> Result<(), ProcessorError> {
        for spec in Self::parameters(ProcessorId(0), DuckerSettings::default()) {
            let id = spec.key.parameter;
            match (params.domain(id), spec.domain) {
                (None, _) => return Err(ProcessorError::MissingParameter),
                (
                    Some(ParamDomain::Float { min, max }),
                    ParamDomain::Float {
                        min: low,
                        max: high,
                    },
                ) if min >= low && max <= high && min <= max => (),
                (Some(actual), expected) if actual == expected => (),
                _ => return Err(ProcessorError::InvalidParameterDomain),
            }
        }
        Ok(())
    }

    fn process(
        &mut self,
        ctx: &ProcessContext,
        io: ProcessIo<'_, S>,
        params: ProcessParameters<'_>,
        mut signals: crate::signal::ProcessSignals<'_>,
    ) {
        let ramps = [
            Self::THRESHOLD,
            Self::ATTACK,
            Self::RELEASE,
            Self::HOLD,
            Self::DEPTH,
            Self::HYSTERESIS,
            Self::SC_HPF_FREQ,
            Self::SC_LPF_FREQ,
            Self::SC_LINK,
        ]
        .map(|id| params.float(id).expect("validated ducker float"));
        let controls = decode_sidechain_controls(&params, Self::SIDECHAIN_IDS);
        let bypass = match params
            .discrete(Self::BYPASS)
            .expect("validated ducker bypass")
        {
            ParamValue::Bool(value) => value,
            _ => unreachable!("validated bool parameter"),
        };
        let switches = [
            bypass,
            controls.audition,
            controls.hpf_enabled,
            controls.lpf_enabled,
        ];
        DynamicsSignals::begin_point(&mut self.signal, &mut signals);
        linked_io!(
            io,
            self,
            "ducker",
            with_side,
            ramps,
            switches,
            sanitize_sample_rate(ctx.processing_sr)
        );
        if ctx.frames != 0
            && let Some(signal) = &self.signal
        {
            signal.publish_reduction(&mut signals, || self.reduction_db as f32);
            let source = self.conditioner.effective_source();
            signal.publish_effective_source(&mut signals, source);
            signal.publish_point(&mut signals, PointDomain::Ducker, source);
            if let Some(detector) = &self.detector
                && signals.demand(detector).is_ok_and(|demand| demand.active)
            {
                let _ = signals.publish(detector, self.block_peak as f32);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::{BufferArena, BufferSlotLayout, PortAccess};
    use crate::control::parameter_channel;
    use moiren_core::protocol::{ApplyAt, ParameterRequest, ReplyCode};

    #[test]
    fn ducker_hysteresis_hold_release_and_retrigger_are_sample_timed() {
        let timing = Timing::new([-6.0, 4.0, 16.0, 2.0, 3.0], 1000.0);
        let mut env = Envelope::default();
        assert_eq!(env.advance(0.45, &timing), 0.0);
        assert_eq!(env.advance(timing.on, &timing), 0.25);
        assert_eq!(env.advance(0.45, &timing), 0.5);
        assert_eq!(env.advance(0.45, &timing), 0.75);
        assert_eq!(env.advance(0.45, &timing), 1.0);
        for _ in 0..2 {
            assert_eq!(env.advance(0.0, &timing), 1.0);
        }
        for i in 1..=8 {
            assert_eq!(env.advance(0.0, &timing), 1.0 - i as f64 / 16.0);
        }
        assert_eq!(env.advance(1.0, &timing), 0.75);
        assert_eq!(env.advance(1.0, &timing), 1.0);
        for _ in 0..18 {
            env.advance(0.0, &timing);
        }
        assert_eq!(env.amount, 0.0);
    }

    #[test]
    fn ducker_rejects_non_external_detection() {
        for source in [SidechainSource::Auto, SidechainSource::Internal] {
            let mut settings = DuckerSettings::default();
            settings.sidechain.source = source;
            assert!(matches!(
                Ducker::prepare(2, ProcessorId(0), settings),
                Err(ProcessorError::InvalidParameterDomain)
            ));
        }
    }

    /// Audit 05-k1 acceptance: with every parameter at rest, the hoisted
    /// block-constant path renders bit-identically to the per-frame path.
    /// The per-frame twin re-commits a same-value one-frame threshold
    /// retarget at every block boundary, so `FloatRamp::constant_value` is
    /// `None` for the whole render while every sample still equals the bare
    /// target (`FloatRamp::sample` returns the target once `progress`
    /// reaches the one-frame duration). The connected feed keeps the block
    /// non-dry, so the envelope path runs on every frame.
    #[test]
    fn static_parameters_render_bit_identically_through_the_per_frame_path() {
        const FRAMES: usize = 24;
        const SR: f64 = 48_000.0;
        let sample = |frame: usize, shift: usize| ((frame * 5 + shift) % 11) as f64 / 11.0;
        let main = [
            (0..FRAMES)
                .map(|frame| sample(frame, 3))
                .collect::<Vec<_>>(),
            (0..FRAMES)
                .map(|frame| sample(frame, 8))
                .collect::<Vec<_>>(),
        ];
        let side = [(0..FRAMES)
            .map(|frame| sample(frame, 5))
            .collect::<Vec<_>>()];
        let mut arena = BufferArena::<f64>::new(
            &[
                BufferSlotLayout {
                    channels: 2,
                    capacity_frames: FRAMES,
                },
                BufferSlotLayout {
                    channels: 2,
                    capacity_frames: FRAMES,
                },
                BufferSlotLayout {
                    channels: 1,
                    capacity_frames: FRAMES,
                },
            ],
            1 << 20,
        )
        .unwrap();
        let input = arena.slot(0).unwrap();
        let feed = arena.slot(2).unwrap();
        for (slot, signal) in [(input, &main[..]), (feed, &side[..])] {
            let seed = arena
                .prepare_io(&[PortAccess::Write { port: 0, slot }])
                .unwrap();
            arena
                .with_io(&seed, 0..FRAMES, |io| {
                    let ProcessIo::Separate { mut outputs, .. } = io else {
                        panic!("expected separate IO")
                    };
                    for (destination, source) in
                        outputs.get_mut(0).unwrap().channels_mut().zip(signal)
                    {
                        for (destination, &source) in destination.iter_mut().zip(source.iter()) {
                            *destination = source;
                        }
                    }
                })
                .unwrap();
        }
        let output = arena.slot(1).unwrap();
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
                PortAccess::Read {
                    port: 1,
                    slot: feed,
                },
            ])
            .unwrap();
        let processor_id = ProcessorId(1);
        let specs = Ducker::parameters(processor_id, DuckerSettings::default()).to_vec();
        let mut render = |events: &[(ParameterId, u64, ParamValue, u32)]| {
            let (mut control, mut parameters) =
                parameter_channel(specs.clone(), 1, 1, 16, FRAMES as u64 + 1).unwrap();
            for (index, &(parameter, at, value, ramp_frames)) in events.iter().enumerate() {
                assert_eq!(
                    control
                        .submit(
                            ParameterRequest {
                                request_id: index as u64 + 1,
                                plan_revision: 1,
                                timeline_epoch: 1,
                                target: ParameterKey {
                                    processor: processor_id,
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
            let bindings = parameters.bindings(processor_id);
            let mut ducker = Ducker::new(2);
            RtProcessor::<f64>::validate_io(&ducker, &io).unwrap();
            RtProcessor::<f64>::validate_parameters(&ducker, parameters.view(&bindings)).unwrap();
            let mut start = 0;
            for count in [8, 8, 8] {
                let mut now = start;
                while now < start + count {
                    let mut remaining = 16;
                    let end = parameters.next_segment_end(
                        now as u64,
                        (start + count) as u64,
                        &mut remaining,
                    ) as usize;
                    let ctx = ProcessContext {
                        timeline_epoch: 1,
                        timeline_start: now as u64,
                        frames: end - now,
                        processing_sr: SR,
                    };
                    arena
                        .with_io(&io, now..end, |io| {
                            ducker.process(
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
                start += count;
            }
            let read = arena
                .prepare_io(&[PortAccess::Read {
                    port: 0,
                    slot: output,
                }])
                .unwrap();
            arena
                .with_io(&read, 0..FRAMES, |io| {
                    let ProcessIo::ReadOnly { inputs } = io else {
                        panic!("expected read-only IO")
                    };
                    inputs
                        .get(0)
                        .unwrap()
                        .channels()
                        .map(|channel| {
                            channel
                                .iter()
                                .map(|sample| sample.to_f64())
                                .collect::<Vec<f64>>()
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap()
        };
        let hoisted = render(&[]);
        let per_frame: Vec<_> = (0..3u64)
            .map(|block| (Ducker::THRESHOLD, block * 8, ParamValue::Float(-32.0), 1u32))
            .collect();
        let per_frame = render(&per_frame);
        assert_eq!(hoisted.len(), per_frame.len());
        for (channel, expected) in per_frame.iter().enumerate() {
            assert_eq!(&hoisted[channel], expected, "channel {channel}");
        }
    }
}
