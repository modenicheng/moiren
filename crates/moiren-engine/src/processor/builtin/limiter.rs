use super::super::{ProcessContext, ProcessorError, RtProcessor};
use super::MAX_CHANNELS;
use super::dynamics::{
    DynamicsPublishers, DynamicsSignals, PointDomain, PointPublisher, constant_ramp_values,
    db_to_gain, float_specs, resolve_float, sanitize_sample_rate, smooth_coefficient, smooth_step,
    validate_float_domains, validate_sidechain_io,
};
use super::sidechain::{
    SidechainConditioner, SidechainControls, SidechainFrame, SidechainParamIds, SidechainSettings,
    decode_sidechain_controls, linked_amplitude, resolve_sidechain_settings, sidechain_specs,
    validate_sidechain_schema,
};
use crate::{
    buffer::{AudioBlock, FrameIo, PreparedIo, ProcessIo},
    control::{FloatRamp, ParamSpec, ProcessParameters},
    sample::ProcessingSample,
};
use moiren_core::protocol::{ParamValue, ParameterId, ProcessorId};
use moiren_signal::{ErasedBinding, LatestValue, PreparedPublisher};

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LimiterSettings {
    pub threshold_db: f64,
    pub release_ms: f64,
    pub input_gain_db: f64,
    /// Sidechain detection conditioning. Defaults keep the pre-sidechain
    /// kernel behaviour, so the frame loop reads them without changing a
    /// single sample.
    pub sidechain: SidechainSettings,
}

impl Default for LimiterSettings {
    fn default() -> Self {
        Self {
            threshold_db: -1.0,
            release_ms: 50.0,
            input_gain_db: 0.0,
            sidechain: SidechainSettings::default(),
        }
    }
}

/// One detection channel's limiter gain (design 27, R-ae). Linked frames
/// advance only slot 0 and write its gain to every channel; unlinked frames
/// advance one envelope per detection channel. Attack is immediate; release
/// is stateful.
#[derive(Debug, Clone, Copy, PartialEq)]
struct LimiterEnvelope {
    gain: f64,
}

impl LimiterEnvelope {
    /// Every channel starts at unity, so the slots start identical and the
    /// first unlinked frame needs no seed copy.
    const IDLE: Self = Self { gain: 1.0 };
}

/// Zero-latency linked peak limiter whose detector runs through the shared
/// sidechain conditioner (design 27, S3a-6b). Attack is immediate; release is
/// stateful. Persistent state occupies fixed storage allocated at
/// construction — one gain slot per budget channel, plus the `MAX_CHANNELS`
/// sidechain scratch (2 KB) since a feed's width is free until a plan binds
/// port 1. Construction fixes the main-IO channel budget that
/// [`Limiter::validate_io`] enforces.
pub struct Limiter {
    envelopes: Box<[LimiterEnvelope]>,
    conditioner: SidechainConditioner,
    main_frame: Box<[f64]>,
    side_frame: Box<[f64]>,
    gains: Box<[f64]>,
    was_linked: bool,
    signal: Option<DynamicsSignals>,
}

/// One frame's detector constants. Built from this frame's ramp samples on
/// the per-frame path, or once per block from completed ramp targets (audit
/// 05-k1) — both run [`LimiterBlock::per_frame`], so a hoisted block is
/// bit-identical to the per-frame values it replaces.
#[derive(Clone, Copy)]
struct LimiterBlock {
    values: [f64; 3],
    threshold: f64,
    input_gain: f64,
    release_coefficient: f64,
    hpf_hz: f64,
    lpf_hz: f64,
    link: f64,
}

impl LimiterBlock {
    /// The same expressions the per-frame path always ran, now in one place.
    fn per_frame(values: [f64; 3], side: [f64; 3], sample_rate: f64) -> Self {
        Self {
            threshold: db_to_gain(values[0]),
            input_gain: db_to_gain(values[2]),
            release_coefficient: smooth_coefficient(values[1], sample_rate),
            values,
            hpf_hz: side[0],
            lpf_hz: side[1],
            link: side[2],
        }
    }
}

impl std::fmt::Debug for Limiter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The conditioner's internals stay module-private; its detection
        // width is the observable part. The scratch buffers and the signal
        // publisher are omitted.
        f.debug_struct("Limiter")
            .field("envelopes", &self.envelopes)
            .field("conditioner_channels", &self.conditioner.channels())
            .field("was_linked", &self.was_linked)
            .finish_non_exhaustive()
    }
}

impl Limiter {
    pub(crate) fn with_point(mut self, publisher: Option<PointPublisher>) -> Self {
        DynamicsSignals::attach_point(&mut self.signal, publisher);
        self
    }

    pub const THRESHOLD: ParameterId = ParameterId(0);
    pub const RELEASE: ParameterId = ParameterId(1);
    pub const INPUT_GAIN: ParameterId = ParameterId(2);
    // Sidechain schema (design 27): the discrete source, the audition and
    // filter switches, the filter frequencies and the stereo-link amount.
    // Appended after the existing ids: the app reads the table by position.
    pub const SC_SOURCE: ParameterId = ParameterId(3);
    pub const SC_AUDITION: ParameterId = ParameterId(4);
    pub const SC_HPF_ENABLED: ParameterId = ParameterId(5);
    pub const SC_HPF_FREQ: ParameterId = ParameterId(6);
    pub const SC_LPF_ENABLED: ParameterId = ParameterId(7);
    pub const SC_LPF_FREQ: ParameterId = ParameterId(8);
    pub const SC_LINK: ParameterId = ParameterId(9);
    const SIDECHAIN_IDS: SidechainParamIds = SidechainParamIds::consecutive(Self::SC_SOURCE);

    const DOMAINS: [(f64, f64); 3] = [(-60.0, 0.0), (0.0, 5_000.0), (-60.0, 60.0)];

    /// Fixes the main-IO channel budget. Panics when the budget leaves the
    /// built-in channel range: `prepare` is the validating entry for lowering,
    /// so direct construction with an out-of-range budget is caller misuse.
    pub fn new(channels: usize) -> Self {
        assert!(
            (1..=MAX_CHANNELS).contains(&channels),
            "limiter channel budget must be within 1..=MAX_CHANNELS"
        );
        Self {
            envelopes: vec![LimiterEnvelope::IDLE; channels].into_boxed_slice(),
            // No rate is known at construction; the conditioner sanitizes and
            // the first block delivers the real one before it conditions a
            // frame. Every heap region below is allocated exactly here, so
            // `process` never allocates.
            conditioner: SidechainConditioner::new(channels, 0.0),
            main_frame: vec![0.0; channels].into_boxed_slice(),
            // The feed width is unknown until a plan binds port 1, so the
            // detection scratch is reserved at the built-in channel ceiling.
            side_frame: vec![0.0; MAX_CHANNELS].into_boxed_slice(),
            gains: vec![0.0; channels].into_boxed_slice(),
            // The slots start identical, which is the linked state.
            was_linked: true,
            signal: None,
        }
    }

    /// Prepares optional publication of the detector's positive dB attenuation.
    /// The gain reduction is the only published topic; the effective source
    /// stays absent (design 27, S3a-7a, R-cx: the existing entry's semantics
    /// are frozen).
    pub(crate) fn with_signal(
        channels: usize,
        publisher: PreparedPublisher<LatestValue<f32>>,
    ) -> Self {
        Self {
            signal: Some(DynamicsSignals::reduction_only(publisher)),
            ..Self::new(channels)
        }
    }

    /// Prepares paired publication of the gain reduction and the effective
    /// detection source the conditioner observes (design 27, S3a-7a). Both
    /// topics are bound together, so this kernel publishes both or neither.
    pub(crate) fn with_signals(channels: usize, publishers: DynamicsPublishers) -> Self {
        Self {
            signal: Some(DynamicsSignals::new(publishers)),
            ..Self::new(channels)
        }
    }

    /// The fixed schema: IDs 0–2 are the bounded floats of `DOMAINS`, 3–9
    /// carry the sidechain settings (source, audition, filters, link), whose
    /// Float domains reuse the conditioner's own frequency range so the
    /// published table cannot drift from the validated settings domain.
    /// Invalid initial settings are rejected by parameter_channel before a
    /// processor can enter render.
    pub fn parameters(id: ProcessorId, settings: LimiterSettings) -> [ParamSpec; 10] {
        let floats = float_specs(
            id,
            &Self::DOMAINS,
            [
                settings.threshold_db,
                settings.release_ms,
                settings.input_gain_db,
            ],
        );
        let sidechain = sidechain_specs(id, Self::SC_SOURCE, &settings.sidechain);
        std::array::from_fn(|index| {
            if index < floats.len() {
                floats[index]
            } else {
                sidechain[index - floats.len()]
            }
        })
    }

    /// Preparation entry used by node lowering:
    /// the kernel and its parameter schema come from one call, so a prepared
    /// kernel and its table cannot drift apart. The signal-publishing variants
    /// (`with_signal` / `with_signals`) replace only the kernel, never this
    /// schema.
    pub fn prepare(
        channels: usize,
        id: ProcessorId,
        settings: LimiterSettings,
    ) -> Result<(Self, Vec<ParamSpec>), ProcessorError> {
        if !(1..=MAX_CHANNELS).contains(&channels) {
            return Err(ProcessorError::InvalidIo);
        }
        if !settings.sidechain.valid() {
            return Err(ProcessorError::InvalidParameterDomain);
        }
        Ok((Self::new(channels), Self::parameters(id, settings).to_vec()))
    }

    /// Effective settings after applying recorded parameter intent by id; the
    /// result feeds both the default kernel construction and
    /// [`Limiter::parameters`].
    pub(crate) fn resolve_settings(
        settings: LimiterSettings,
        mut intent: impl FnMut(ParameterId, ParamValue) -> ParamValue,
    ) -> LimiterSettings {
        LimiterSettings {
            threshold_db: resolve_float(&mut intent, Self::THRESHOLD, settings.threshold_db),
            release_ms: resolve_float(&mut intent, Self::RELEASE, settings.release_ms),
            input_gain_db: resolve_float(&mut intent, Self::INPUT_GAIN, settings.input_gain_db),
            sidechain: resolve_sidechain_settings(
                &mut intent,
                Self::SIDECHAIN_IDS,
                settings.sidechain,
            ),
        }
    }
    /// Advances one channel's limiter gain toward the frame's `peak` and
    /// returns it. Body moved verbatim from the pre-sidechain frame loop;
    /// only the state moved from `self` into the passed envelope, whose
    /// per-channel slots the unlinked path advances (R-ae). The frame
    /// constants arrive preformed in `block` (audit 05-k1): the threshold
    /// and input-gain conversions and the release smoothing fraction are
    /// built once per frame — once per block when the ramps are at rest.
    fn envelope_gain(envelope: &mut LimiterEnvelope, peak: f64, block: &LimiterBlock) -> f64 {
        let target = if peak > block.threshold {
            block.threshold / peak
        } else {
            1.0
        };
        envelope.gain = if target < envelope.gain {
            target
        } else {
            smooth_step(
                envelope.gain,
                target,
                block.values[1],
                block.release_coefficient,
            )
        };
        envelope.gain
    }

    /// The published detector reading (R-p, R-bx). Linked frames advance only
    /// slot 0 and every channel renders with its gain (R-ae), so after a
    /// linked frame the reading is slot 0's value — exactly what the
    /// pre-sidechain kernel published. Unlinked frames keep every slot live,
    /// so there the reading is the largest per-channel attenuation.
    fn published_reduction_db(&self) -> f64 {
        if self.was_linked {
            (-20.0 * self.envelopes[0].gain.log10()).max(0.0)
        } else {
            self.envelopes
                .iter()
                .map(|envelope| (-20.0 * envelope.gain.log10()).max(0.0))
                .reduce(f64::max)
                .unwrap_or(0.0)
        }
    }

    /// One kernel for both transports. In-place storage reads the value it is
    /// about to replace, so detection must complete before any linked channel
    /// of the frame is overwritten — the read fold precedes the write loop.
    ///
    /// `feed` carries port 1's read-only block when the sidechain port is
    /// connected and `None` when it is not; a connected zero-width feed is
    /// folded to unconnected here (`feed_width == 0` maps to `None`), a
    /// shape `validate_io` already makes unreachable. `controls` is the
    /// block-constant discrete schema; the filter frequencies and the stereo
    /// link ride per-frame ramp samples in `side_ramps` (HPF, LPF, link).
    fn process_linked<S: ProcessingSample, Io: FrameIo<S>>(
        &mut self,
        io: &mut Io,
        feed: Option<AudioBlock<'_, S>>,
        ramps: [FloatRamp; 3],
        side_ramps: [FloatRamp; 3],
        controls: SidechainControls,
        sample_rate: f64,
    ) {
        let sample_rate = sanitize_sample_rate(sample_rate);
        // The kernel learns its rate from the context every block (as before);
        // stationary rates hit the conditioner's coefficient caches.
        self.conditioner.set_sample_rate(sample_rate);
        let mut point = self.signal.as_mut().and_then(DynamicsSignals::block);
        let channels = io.channel_count();
        // Audit 05-k1: when every core and sidechain ramp has completed, the
        // per-frame samples are the bare ramp targets, so one block built
        // from `constant_ramp_values` serves the whole frame loop. One active
        // ramp keeps the per-frame construction below.
        let hoisted = match (
            constant_ramp_values(&ramps),
            constant_ramp_values(&side_ramps),
        ) {
            (Some(values), Some(side)) => Some(LimiterBlock::per_frame(values, side, sample_rate)),
            _ => None,
        };
        for frame in 0..io.frames() {
            // Complete detection before overwriting any linked channel.
            for channel in 0..channels {
                self.main_frame[channel] = io.read(channel, frame);
            }
            let feed_width = feed.as_ref().map_or(0, |feed| feed.channel_count());
            if let Some(feed) = feed.as_ref() {
                for channel in 0..feed_width {
                    self.side_frame[channel] = feed.channel(channel)[frame].to_f64();
                }
            }
            let block = match hoisted {
                Some(block) => block,
                None => {
                    let values = ramps.map(|ramp| ramp.sample(frame));
                    let side = side_ramps.map(|ramp| ramp.sample(frame));
                    LimiterBlock::per_frame(values, side, sample_rate)
                }
            };
            // Disjoint-field borrows: `sc` keeps the conditioner and its
            // (possibly borrowed-back) detection slice alive, while the
            // envelope, gain and flag updates below go through other fields.
            let sc = self.conditioner.frame(
                &self.main_frame[..channels],
                (feed_width > 0).then(|| &self.side_frame[..feed_width]),
                SidechainFrame {
                    source: controls.source,
                    audition: controls.audition,
                    hpf_enabled: controls.hpf_enabled,
                    hpf_freq_hz: block.hpf_hz,
                    lpf_enabled: controls.lpf_enabled,
                    lpf_freq_hz: block.lpf_hz,
                },
            );
            let input_gain = block.input_gain;
            if block.link >= 1.0 {
                // Linked fast path (the link >= 1.0 clause of R-ak),
                // numerically the pre-sidechain kernel: the gained amplitude
                // maximum drives slot 0's envelope and its gain serves every
                // channel.
                let peak = (0..channels).fold(0.0_f64, |peak, channel| {
                    peak.max(sc.samples[channel].abs() * input_gain)
                });
                let gain = Self::envelope_gain(&mut self.envelopes[0], peak, &block);
                if let Some(point) = point.as_deref_mut() {
                    point.observe(peak, gain, block.values[2], 0.);
                }
                self.gains[..channels].fill(gain);
                self.was_linked = true;
            } else {
                // Leaving the linked path seeds every slot with slot 0's
                // running state so the per-channel envelopes continue from it
                // instead of restarting from silence (R-ae).
                if self.was_linked {
                    let seed = self.envelopes[0];
                    self.envelopes.fill(seed);
                }
                self.was_linked = false;
                // R-ak: the link blends in the linear amplitude domain after
                // the input gain — each channel feeds its own envelope with
                // its gained peak pulled toward the loudest channel's.
                let peak_max = (0..channels).fold(0.0_f64, |peak, channel| {
                    peak.max(sc.samples[channel].abs() * input_gain)
                });
                for channel in 0..channels {
                    let peak = linked_amplitude(
                        sc.samples[channel].abs() * input_gain,
                        peak_max,
                        block.link,
                    );
                    self.gains[channel] =
                        Self::envelope_gain(&mut self.envelopes[channel], peak, &block);
                    if let Some(point) = point.as_deref_mut() {
                        point.observe(peak, self.gains[channel], block.values[2], 0.);
                    }
                }
            }
            for channel in 0..channels {
                let out = self.main_frame[channel] * input_gain * self.gains[channel];
                // Audition blends the conditioned detection signal in; the
                // plain path must not add a single multiplication (R-af).
                let out = if sc.audition_mix > 0.0 {
                    (1.0 - sc.audition_mix) * out + sc.audition_mix * sc.samples[channel]
                } else {
                    out
                };
                io.write(channel, frame, S::from_f64(out));
            }
        }
    }
}

impl<S: ProcessingSample> RtProcessor<S> for Limiter {
    fn signal_bindings(&self) -> &[ErasedBinding] {
        DynamicsSignals::bindings(&self.signal)
    }

    fn validate_io(&self, io: &PreparedIo) -> Result<(), ProcessorError> {
        // The sidechain contract admits the optional detection feed; the
        // budget prepared at construction caps the main width (Eq precedent).
        validate_sidechain_io(io)?;
        if io
            .input_channels(0)
            .is_some_and(|width| width <= self.envelopes.len())
        {
            Ok(())
        } else {
            Err(ProcessorError::InvalidIo)
        }
    }

    /// The sidechain feed may connect, disconnect or change width across a
    /// plan swap while this kernel and its envelopes migrate unchanged
    /// (design 27, R-ah).
    fn supports_dynamic_sidechain_io(&self) -> bool {
        true
    }

    fn validate_parameters(&self, params: ProcessParameters<'_>) -> Result<(), ProcessorError> {
        // Check presence first, so missing/type-mismatched schema has one error.
        for index in 0..3 {
            params
                .float(ParameterId(index))
                .ok_or(ProcessorError::MissingParameter)?;
        }
        validate_float_domains(&params, &Self::DOMAINS)?;
        validate_sidechain_schema(&params, Self::SIDECHAIN_IDS)
    }

    fn process(
        &mut self,
        ctx: &ProcessContext,
        io: ProcessIo<'_, S>,
        params: ProcessParameters<'_>,
        signals: crate::signal::ProcessSignals<'_>,
    ) {
        let ramps: [_; 3] = std::array::from_fn(|index| {
            params
                .float(ParameterId(index as u32))
                .expect("validated limiter parameter")
        });
        let side_ramps: [_; 3] = [Self::SC_HPF_FREQ, Self::SC_LPF_FREQ, Self::SC_LINK]
            .map(|id| params.float(id).expect("validated limiter parameter"));
        // The discrete schema rides the block-constant parameter state (a
        // discrete change applies at a block boundary), decoded exactly like
        // `resolve_settings` decodes it.
        let controls = decode_sidechain_controls(&params, Self::SIDECHAIN_IDS);
        let mut signals = signals;
        DynamicsSignals::begin_point(&mut self.signal, &mut signals);
        linked_io!(
            io,
            self,
            "limiter",
            with_side,
            ramps,
            side_ramps,
            controls,
            ctx.processing_sr
        );
        if ctx.frames != 0
            && let Some(signal) = &self.signal
        {
            signal.publish_reduction(&mut signals, || self.published_reduction_db() as f32);
            // R-cy: the conditioner remembers the frame's observed source, so
            // this is one field read beside the reduction — no re-derived
            // selection match (design 27, S3a-7a, R-cy).
            let source = self.conditioner.effective_source();
            signal.publish_effective_source(&mut signals, source);
            signal.publish_point(&mut signals, PointDomain::Gain, source);
        }
    }
}
