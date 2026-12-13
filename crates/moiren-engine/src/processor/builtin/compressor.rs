use super::super::{ProcessContext, ProcessorError, RtProcessor};
use super::MAX_CHANNELS;
use super::dynamics::{
    DynamicsPublishers, DynamicsSignals, PointDomain, PointPublisher, db_to_gain, float_specs,
    resolve_bool, resolve_float, resolve_int, smooth, validate_float_domains,
    validate_sidechain_io,
};
use super::sidechain::{
    FREQUENCY_RANGE, SidechainConditioner, SidechainControls, SidechainFrame, SidechainSettings,
    SidechainSource, linked_level_db,
};
use crate::{
    buffer::{AudioBlock, FrameIo, PreparedIo, ProcessIo},
    control::{FloatRamp, ParamDomain, ParamSpec, ProcessParameters},
    sample::ProcessingSample,
};
use moiren_core::protocol::{ParamValue, ParameterId, ParameterKey, ProcessorId};
use moiren_signal::{ErasedBinding, LatestValue, PreparedPublisher};

/// Initial control-side values. Gains, threshold and knee are dB; times are ms.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CompressorSettings {
    pub input_gain_db: f64,
    pub threshold_db: f64,
    pub ratio: f64,
    pub attack_ms: f64,
    pub release_ms: f64,
    pub hold_ms: f64,
    pub knee_db: f64,
    pub makeup_gain_db: f64,
    pub output_gain_db: f64,
    pub mix: f64,
    /// Sidechain detection conditioning. Defaults keep the pre-sidechain
    /// kernel behaviour, so the frame loop reads them without changing a
    /// single sample.
    pub sidechain: SidechainSettings,
}

impl Default for CompressorSettings {
    fn default() -> Self {
        Self {
            input_gain_db: 0.0,
            threshold_db: -18.0,
            ratio: 4.0,
            attack_ms: 10.0,
            release_ms: 100.0,
            hold_ms: 0.0,
            knee_db: 6.0,
            makeup_gain_db: 0.0,
            output_gain_db: 0.0,
            mix: 1.0,
            sidechain: SidechainSettings::default(),
        }
    }
}

/// One detection channel's envelope state (design 27, R-ae). Linked frames
/// advance only slot 0 and write its gain to every channel; unlinked frames
/// advance one envelope per detection channel.
#[derive(Debug, Clone, Copy, PartialEq)]
struct CompressorEnvelope {
    reduction_db: f64,
    hold_elapsed_frames: u64,
}

impl CompressorEnvelope {
    /// Every channel starts idle, so the slots start identical and the first
    /// unlinked frame needs no seed copy.
    const IDLE: Self = Self {
        reduction_db: 0.0,
        hold_elapsed_frames: 0,
    };
}

/// Feedforward peak compressor whose detector runs through the shared
/// sidechain conditioner (design 27, S3a-4b). Persistent state occupies fixed
/// storage allocated at construction — one envelope, gain and main-frame slot
/// per budget channel, plus the `MAX_CHANNELS` sidechain scratch (2 KB) since
/// a feed's width is free until a plan binds port 1. Construction fixes the
/// main-IO channel budget that [`Compressor::validate_io`] enforces.
pub struct Compressor {
    envelopes: Box<[CompressorEnvelope]>,
    conditioner: SidechainConditioner,
    main_frame: Box<[f64]>,
    side_frame: Box<[f64]>,
    gains: Box<[f64]>,
    was_linked: bool,
    signal: Option<DynamicsSignals>,
}

impl std::fmt::Debug for Compressor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The conditioner's internals stay module-private; its detection
        // width is the observable part. The scratch buffers and the signal
        // publisher are omitted.
        f.debug_struct("Compressor")
            .field("envelopes", &self.envelopes)
            .field("conditioner_channels", &self.conditioner.channels())
            .field("was_linked", &self.was_linked)
            .finish_non_exhaustive()
    }
}

impl Compressor {
    pub(crate) fn with_point(mut self, publisher: Option<PointPublisher>) -> Self {
        DynamicsSignals::attach_point(&mut self.signal, publisher);
        self
    }

    pub const INPUT_GAIN: ParameterId = ParameterId(0);
    pub const THRESHOLD: ParameterId = ParameterId(1);
    pub const RATIO: ParameterId = ParameterId(2);
    pub const ATTACK: ParameterId = ParameterId(3);
    pub const RELEASE: ParameterId = ParameterId(4);
    pub const HOLD: ParameterId = ParameterId(5);
    pub const KNEE: ParameterId = ParameterId(6);
    pub const MAKEUP_GAIN: ParameterId = ParameterId(7);
    pub const OUTPUT_GAIN: ParameterId = ParameterId(8);
    pub const MIX: ParameterId = ParameterId(9);
    // Sidechain schema (design 27): the discrete source, the audition and
    // filter switches, the filter frequencies and the stereo-link amount.
    pub const SC_SOURCE: ParameterId = ParameterId(10);
    pub const SC_AUDITION: ParameterId = ParameterId(11);
    pub const SC_HPF_ENABLED: ParameterId = ParameterId(12);
    pub const SC_HPF_FREQ: ParameterId = ParameterId(13);
    pub const SC_LPF_ENABLED: ParameterId = ParameterId(14);
    pub const SC_LPF_FREQ: ParameterId = ParameterId(15);
    pub const SC_LINK: ParameterId = ParameterId(16);

    const DOMAINS: [(f64, f64); 10] = [
        (-60.0, 60.0),
        (-120.0, 24.0),
        (1.0, 100.0),
        (0.0, 60_000.0),
        (0.0, 60_000.0),
        (0.0, 60_000.0),
        (0.0, 60.0),
        (-60.0, 60.0),
        (-60.0, 60.0),
        (0.0, 1.0),
    ];

    /// Fixes the main-IO channel budget. Panics when the budget leaves the
    /// built-in channel range: `prepare` is the validating entry for lowering,
    /// so direct construction with an out-of-range budget is caller misuse.
    pub fn new(channels: usize) -> Self {
        assert!(
            (1..=MAX_CHANNELS).contains(&channels),
            "compressor channel budget must be within 1..=MAX_CHANNELS"
        );
        Self {
            envelopes: vec![CompressorEnvelope::IDLE; channels].into_boxed_slice(),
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
    pub fn with_signal(channels: usize, publisher: PreparedPublisher<LatestValue<f32>>) -> Self {
        Self {
            signal: Some(DynamicsSignals::reduction_only(publisher)),
            ..Self::new(channels)
        }
    }

    /// Prepares paired publication of the gain reduction and the effective
    /// detection source the conditioner observes (design 27, S3a-7a). Both
    /// topics are bound together, so this kernel publishes both or neither.
    pub fn with_signals(channels: usize, publishers: DynamicsPublishers) -> Self {
        Self {
            signal: Some(DynamicsSignals::new(publishers)),
            ..Self::new(channels)
        }
    }

    /// The fixed schema: IDs 0–9 are the bounded floats of `DOMAINS`, 10–16
    /// carry the sidechain settings (source, audition, filters, link), whose
    /// Float domains reuse the conditioner's own frequency range so the
    /// published table cannot drift from the validated settings domain.
    /// Invalid initial settings are rejected by parameter_channel before a
    /// processor can enter render.
    pub fn parameters(id: ProcessorId, settings: CompressorSettings) -> [ParamSpec; 17] {
        let floats = float_specs(
            id,
            &Self::DOMAINS,
            [
                settings.input_gain_db,
                settings.threshold_db,
                settings.ratio,
                settings.attack_ms,
                settings.release_ms,
                settings.hold_ms,
                settings.knee_db,
                settings.makeup_gain_db,
                settings.output_gain_db,
                settings.mix,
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
        let side = settings.sidechain;
        let (freq_min, freq_max) = FREQUENCY_RANGE;
        let sidechain = [
            spec(
                Self::SC_SOURCE,
                ParamDomain::Int { min: 0, max: 2 },
                ParamValue::Int(side.source.to_int()),
            ),
            spec(
                Self::SC_AUDITION,
                ParamDomain::Bool,
                ParamValue::Bool(side.audition),
            ),
            spec(
                Self::SC_HPF_ENABLED,
                ParamDomain::Bool,
                ParamValue::Bool(side.hpf_enabled),
            ),
            spec(
                Self::SC_HPF_FREQ,
                ParamDomain::Float {
                    min: freq_min,
                    max: freq_max,
                },
                ParamValue::Float(side.hpf_freq_hz),
            ),
            spec(
                Self::SC_LPF_ENABLED,
                ParamDomain::Bool,
                ParamValue::Bool(side.lpf_enabled),
            ),
            spec(
                Self::SC_LPF_FREQ,
                ParamDomain::Float {
                    min: freq_min,
                    max: freq_max,
                },
                ParamValue::Float(side.lpf_freq_hz),
            ),
            spec(
                Self::SC_LINK,
                ParamDomain::Float { min: 0.0, max: 1.0 },
                ParamValue::Float(side.stereo_link),
            ),
        ];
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
        settings: CompressorSettings,
    ) -> Result<(Self, Vec<ParamSpec>), ProcessorError> {
        if !(1..=MAX_CHANNELS).contains(&channels) {
            return Err(ProcessorError::InvalidIo);
        }
        if !settings.sidechain.valid() {
            return Err(ProcessorError::InvalidParameterDomain);
        }
        Ok((Self::new(channels), Self::parameters(id, settings).to_vec()))
    }

    /// Effective settings after applying recorded parameter intent by id. Each
    /// field is keyed by its named constant — never by declaration order — so
    /// reordering `CompressorSettings` can no longer silently misroute intent
    /// (the hazard of the positional backfill this replaces). The result feeds
    /// both the default kernel construction and [`Compressor::parameters`],
    /// keeping the bound kernel and its schema from drifting apart.
    pub(crate) fn resolve_settings(
        settings: CompressorSettings,
        mut intent: impl FnMut(ParameterId, ParamValue) -> ParamValue,
    ) -> CompressorSettings {
        let sidechain = settings.sidechain;
        CompressorSettings {
            input_gain_db: resolve_float(&mut intent, Self::INPUT_GAIN, settings.input_gain_db),
            threshold_db: resolve_float(&mut intent, Self::THRESHOLD, settings.threshold_db),
            ratio: resolve_float(&mut intent, Self::RATIO, settings.ratio),
            attack_ms: resolve_float(&mut intent, Self::ATTACK, settings.attack_ms),
            release_ms: resolve_float(&mut intent, Self::RELEASE, settings.release_ms),
            hold_ms: resolve_float(&mut intent, Self::HOLD, settings.hold_ms),
            knee_db: resolve_float(&mut intent, Self::KNEE, settings.knee_db),
            makeup_gain_db: resolve_float(&mut intent, Self::MAKEUP_GAIN, settings.makeup_gain_db),
            output_gain_db: resolve_float(&mut intent, Self::OUTPUT_GAIN, settings.output_gain_db),
            mix: resolve_float(&mut intent, Self::MIX, settings.mix),
            sidechain: SidechainSettings {
                source: SidechainSource::from_int(resolve_int(
                    &mut intent,
                    Self::SC_SOURCE,
                    sidechain.source.to_int(),
                )),
                audition: resolve_bool(&mut intent, Self::SC_AUDITION, sidechain.audition),
                hpf_enabled: resolve_bool(&mut intent, Self::SC_HPF_ENABLED, sidechain.hpf_enabled),
                hpf_freq_hz: resolve_float(&mut intent, Self::SC_HPF_FREQ, sidechain.hpf_freq_hz),
                lpf_enabled: resolve_bool(&mut intent, Self::SC_LPF_ENABLED, sidechain.lpf_enabled),
                lpf_freq_hz: resolve_float(&mut intent, Self::SC_LPF_FREQ, sidechain.lpf_freq_hz),
                stereo_link: resolve_float(&mut intent, Self::SC_LINK, sidechain.stereo_link),
            },
        }
    }

    // Giannoulis / Massberg / Reiss, JAES 2012, Eq. (4):
    // https://joshreiss.github.io/documents/2012/GiannoulisMassbergReiss-dynamicrangecompression-JAES2012.pdf
    /// The soft-knee attenuation curve shared with the gate's expander
    /// (design 27, S3a-5c, R-ai/R-bc): the gate passes its overshoot as the
    /// first two arguments, in whichever order expresses "how far past the
    /// threshold" (downward) or "how far above it" (duck). Body untouched.
    pub fn target_reduction(level_db: f64, threshold: f64, ratio: f64, knee: f64) -> f64 {
        let above = level_db - threshold;
        let slope = 1.0 - 1.0 / ratio;
        if above <= -knee * 0.5 {
            0.0
        } else if knee > 0.0 && above < knee * 0.5 {
            slope * (above + knee * 0.5).powi(2) / (2.0 * knee)
        } else {
            slope * above
        }
    }

    /// The detector level of one peak (R-t): dB conversion with the input
    /// gain folded in, `−inf` at exact silence. Both detection sources take it
    /// identically; the expression is unchanged from the pre-sidechain
    /// `coefficient`.
    fn detector_level_db(peak: f64, values: [f64; 10]) -> f64 {
        // Adding input gain in dB avoids overflowing the detector's amplitude.
        if peak == 0.0 {
            f64::NEG_INFINITY
        } else {
            20.0 * peak.log10() + values[0]
        }
    }

    /// Advances one channel's envelope toward the target `level_db` implies
    /// and returns the frame's gain. Body moved verbatim from the pre-sidechain
    /// `coefficient`; only the state moved from `self` into the passed
    /// envelope, whose per-channel slots the unlinked path advances (R-ae).
    fn envelope_gain(
        envelope: &mut CompressorEnvelope,
        level_db: f64,
        values: [f64; 10],
        sr: f64,
    ) -> f64 {
        let target = Self::target_reduction(level_db, values[1], values[2], values[6]);
        if target >= envelope.reduction_db {
            envelope.reduction_db = smooth(envelope.reduction_db, target, values[3], sr);
            envelope.hold_elapsed_frames = 0;
        } else if envelope.hold_elapsed_frames < (values[5] * (sr / 1000.0)).ceil() as u64 {
            envelope.hold_elapsed_frames = envelope.hold_elapsed_frames.saturating_add(1);
        } else {
            envelope.reduction_db = smooth(envelope.reduction_db, target, values[4], sr);
        }
        let wet_gain = db_to_gain(values[0] - envelope.reduction_db + values[7]);
        ((1.0 - values[9]) + values[9] * wet_gain) * db_to_gain(values[8])
    }

    /// The published detector reading (R-p). Linked frames advance only slot
    /// 0 and every channel renders with its gain (R-ae), so after a linked
    /// frame the reading is slot 0's value — exactly what the pre-sidechain
    /// kernel published. Unlinked frames keep every slot live, so there the
    /// reading is the largest per-channel attenuation.
    fn published_reduction_db(&self) -> f64 {
        if self.was_linked {
            self.envelopes[0].reduction_db
        } else {
            self.envelopes
                .iter()
                .map(|envelope| envelope.reduction_db)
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
        ramps: [FloatRamp; 10],
        side_ramps: [FloatRamp; 3],
        controls: SidechainControls,
        sample_rate: f64,
    ) {
        // The kernel learns its rate from the context every block (as before);
        // stationary rates hit the conditioner's coefficient caches.
        self.conditioner.set_sample_rate(sample_rate);
        let mut point = self.signal.as_mut().and_then(DynamicsSignals::block);
        let channels = io.channel_count();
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
            let values = ramps.map(|ramp| ramp.sample(frame));
            let [hpf_hz, lpf_hz, link] = side_ramps.map(|ramp| ramp.sample(frame));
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
                    hpf_freq_hz: hpf_hz,
                    lpf_enabled: controls.lpf_enabled,
                    lpf_freq_hz: lpf_hz,
                },
            );
            if link >= 1.0 {
                // Linked fast path (the link >= 1.0 clause of R-o),
                // numerically the pre-sidechain kernel: one envelope serves
                // every channel, and the amplitude maximum converts to dB
                // once.
                let peak = (0..channels)
                    .fold(0.0_f64, |peak, channel| peak.max(sc.samples[channel].abs()));
                let level = Self::detector_level_db(peak, values);
                let gain = Self::envelope_gain(&mut self.envelopes[0], level, values, sample_rate);
                if let Some(point) = point.as_deref_mut() {
                    point.observe(
                        level,
                        self.envelopes[0].reduction_db,
                        values[0],
                        values[7] + values[8],
                    );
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
                // R-o: the loudest channel's level converts from the amplitude
                // maximum once; each channel blends its own level against it.
                let peak_max = (0..channels)
                    .fold(0.0_f64, |peak, channel| peak.max(sc.samples[channel].abs()));
                let level_max = Self::detector_level_db(peak_max, values);
                for channel in 0..channels {
                    let level = Self::detector_level_db(sc.samples[channel].abs(), values);
                    let blended = linked_level_db(level, level_max, link);
                    self.gains[channel] = Self::envelope_gain(
                        &mut self.envelopes[channel],
                        blended,
                        values,
                        sample_rate,
                    );
                    if let Some(point) = point.as_deref_mut() {
                        point.observe(
                            blended,
                            self.envelopes[channel].reduction_db,
                            values[0],
                            values[7] + values[8],
                        );
                    }
                }
            }
            for channel in 0..channels {
                let out = io.read(channel, frame) * self.gains[channel];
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

impl<S: ProcessingSample> RtProcessor<S> for Compressor {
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
        for index in 0..10 {
            params
                .float(ParameterId(index))
                .ok_or(ProcessorError::MissingParameter)?;
        }
        validate_float_domains(&params, &Self::DOMAINS)?;
        // Discrete shapes must match exactly: the source is an Int over the
        // three requestable sources, the switches are Bools. The sidechain
        // Float domains must fit the same supported ranges the parameter
        // table publishes, mirroring `validate_float_domains`.
        for (id, expected) in [
            (Self::SC_SOURCE, ParamDomain::Int { min: 0, max: 2 }),
            (Self::SC_AUDITION, ParamDomain::Bool),
            (Self::SC_HPF_ENABLED, ParamDomain::Bool),
            (Self::SC_LPF_ENABLED, ParamDomain::Bool),
        ] {
            params
                .discrete(id)
                .ok_or(ProcessorError::MissingParameter)?;
            if params.domain(id) != Some(expected) {
                return Err(ProcessorError::InvalidParameterDomain);
            }
        }
        let (freq_min, freq_max) = FREQUENCY_RANGE;
        for (id, (supported_min, supported_max)) in [
            (Self::SC_HPF_FREQ, (freq_min, freq_max)),
            (Self::SC_LPF_FREQ, (freq_min, freq_max)),
            (Self::SC_LINK, (0.0, 1.0)),
        ] {
            params.float(id).ok_or(ProcessorError::MissingParameter)?;
            match params.domain(id) {
                Some(ParamDomain::Float { min, max })
                    if min.is_finite()
                        && max.is_finite()
                        && min >= supported_min
                        && max <= supported_max
                        && min <= max => {}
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
        signals: crate::signal::ProcessSignals<'_>,
    ) {
        let ramps: [_; 10] = std::array::from_fn(|index| {
            params
                .float(ParameterId(index as u32))
                .expect("validated compressor parameter")
        });
        let side_ramps: [_; 3] = [Self::SC_HPF_FREQ, Self::SC_LPF_FREQ, Self::SC_LINK]
            .map(|id| params.float(id).expect("validated compressor parameter"));
        // The discrete schema rides the block-constant parameter state (a
        // discrete change applies at a block boundary), decoded exactly like
        // `resolve_settings` decodes it.
        let source = match params
            .discrete(Self::SC_SOURCE)
            .expect("validated compressor parameter")
        {
            ParamValue::Int(value) => SidechainSource::from_int(value),
            _ => unreachable!("validated int parameter"),
        };
        let [audition, hpf_enabled, lpf_enabled] = [
            Self::SC_AUDITION,
            Self::SC_HPF_ENABLED,
            Self::SC_LPF_ENABLED,
        ]
        .map(
            |id| match params.discrete(id).expect("validated compressor parameter") {
                ParamValue::Bool(value) => value,
                _ => unreachable!("validated bool parameter"),
            },
        );
        let controls = SidechainControls {
            source,
            audition,
            hpf_enabled,
            lpf_enabled,
        };
        let mut signals = signals;
        DynamicsSignals::begin_point(&mut self.signal, &mut signals);
        linked_io!(
            io,
            self,
            "compressor",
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
            signal.publish_point(&mut signals, PointDomain::Compressor, source);
        }
    }
}

#[cfg(test)]
mod signal_tests {
    use super::*;
    use crate::{
        buffer::{BufferArena, BufferSlotId, BufferSlotLayout, PortAccess, PreparedIo},
        control::parameter_channel,
        processor::EffectiveSource,
    };
    use moiren_signal::Bus;

    /// Fills both channels of an arena input slot with `level`.
    fn fill_loudness<S: ProcessingSample>(
        arena: &mut BufferArena<S>,
        slot: BufferSlotId,
        level: f64,
    ) {
        let seed = arena
            .prepare_io(&[PortAccess::Write { port: 0, slot }])
            .unwrap();
        arena
            .with_io(&seed, 0..4, |io| {
                let ProcessIo::Separate { mut outputs, .. } = io else {
                    panic!()
                };
                for channel in outputs.get_mut(0).unwrap().channels_mut() {
                    channel.fill(S::from_f64(level));
                }
            })
            .unwrap();
    }

    /// Two-channel separate IO over an arena whose first two slots are the
    /// main input and output at 4 frames.
    fn two_channel_io<S: ProcessingSample>(arena: &mut BufferArena<S>) -> PreparedIo {
        let input = arena.slot(0).unwrap();
        let output = arena.slot(1).unwrap();
        arena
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
            .unwrap()
    }

    #[test]
    fn work_point_pairs_the_peak_with_its_own_channel_and_frame_not_the_block_end() {
        let mut bus = Bus::new(Default::default()).unwrap();
        let topic = bus.register_latest_value("work/point", None).unwrap();
        let meter = bus.register_latest_value("work/meter", 0_f32).unwrap();
        let (control, mut host) = bus.create_host(2).unwrap();
        let key = control.new_binding().unwrap();
        let point = control.prepare(&topic, key).unwrap();
        let reduction = control.prepare(&meter, key).unwrap();
        let update = control
            .prepare_update(&[reduction.erase(), point.erase()])
            .unwrap();
        let op = update.op_bindings(key).unwrap();
        drop(host.activate(update).unwrap());
        let mut kernel = Compressor::with_signal(2, reduction).with_point(Some(point));
        let settings = CompressorSettings {
            threshold_db: -12.,
            knee_db: 0.,
            ratio: 2.,
            attack_ms: 0.,
            release_ms: 0.,
            hold_ms: 0.,
            input_gain_db: 3.,
            makeup_gain_db: 2.,
            output_gain_db: -1.,
            sidechain: SidechainSettings {
                stereo_link: 0.,
                ..Default::default()
            },
            ..Default::default()
        };
        let (_, params) = parameter_channel(
            Compressor::parameters(ProcessorId(1), settings).to_vec(),
            1,
            1,
            4,
            64,
        )
        .unwrap();
        let bindings = params.bindings(ProcessorId(1));
        let mut arena = BufferArena::<f64>::new(
            &[BufferSlotLayout {
                channels: 2,
                capacity_frames: 4,
            }; 2],
            4096,
        )
        .unwrap();
        let input = arena.slot(0).unwrap();
        let seed = arena
            .prepare_io(&[PortAccess::Write {
                port: 0,
                slot: input,
            }])
            .unwrap();
        let io = two_channel_io(&mut arena);
        let mut reader = bus.subscribe(&topic, Default::default()).unwrap();
        let mut end = bus.subscribe(&meter, Default::default()).unwrap();
        for (block, peak) in [1., 0.5, 0.].into_iter().enumerate() {
            arena
                .with_io(&seed, 0..4, |io| {
                    let ProcessIo::Separate { mut outputs, .. } = io else {
                        unreachable!()
                    };
                    for (index, channel) in outputs.get_mut(0).unwrap().channels_mut().enumerate() {
                        channel.fill(0.);
                        channel[1] = if index == 0 { peak * 0.1 } else { peak };
                    }
                })
                .unwrap();
            host.begin_block();
            let ctx = ProcessContext {
                timeline_epoch: 1,
                timeline_start: block as u64 * 4,
                frames: 4,
                processing_sr: 48_000.,
            };
            arena
                .with_io(&io, 0..4, |io| {
                    kernel.process(&ctx, io, params.view(&bindings), host.scope(&op).into())
                })
                .unwrap();
            crate::test_support::pump(&mut bus);
            let measured = reader.read_latest().unwrap().value;
            assert_eq!(end.read_latest().unwrap().value, 0.);
            if peak == 0. {
                assert!(measured.is_none());
                continue;
            }
            let point = measured.unwrap();
            let db = 20. * peak.log10();
            assert!((f64::from(point.input_db) - db).abs() < 1e-5);
            assert!((f64::from(point.reduction_db) - (db + 15.) / 2.).abs() < 1e-5);
            assert_eq!(point.trim_db, 4.);
            assert_eq!(point.source, EffectiveSource::Internal);
        }
    }

    #[test]
    fn signal_publishes_private_reduction_field_and_demand_never_resets_dsp() {
        fn check<S: ProcessingSample>(in_place: bool) {
            let mut bus = Bus::new(Default::default()).unwrap();
            let topic = bus
                .register_latest_value("compressor/private", 0.0_f32)
                .unwrap();
            let (control, mut host) = bus.create_host(2).unwrap();
            let key = control.new_binding().unwrap();
            let publisher = control.prepare(&topic, key).unwrap();
            let update = control.prepare_update(&[publisher.erase()]).unwrap();
            let op = update.op_bindings(key).unwrap();
            drop(host.activate(update).unwrap());
            let mut compressor = Compressor::with_signal(2, publisher);
            let mut baseline = Compressor::new(2);
            let settings = CompressorSettings {
                threshold_db: -12.0,
                knee_db: 0.0,
                attack_ms: 2.0,
                input_gain_db: 6.0,
                makeup_gain_db: 3.0,
                output_gain_db: -2.0,
                mix: 0.0,
                ..Default::default()
            };
            let (_, parameters) = parameter_channel(
                Compressor::parameters(ProcessorId(1), settings).to_vec(),
                1,
                1,
                4,
                64,
            )
            .unwrap();
            let params = parameters.bindings(ProcessorId(1));
            let mut arena = BufferArena::<S>::new(
                &[BufferSlotLayout {
                    channels: 2,
                    capacity_frames: 4,
                }; 2],
                4096,
            )
            .unwrap();
            let input = arena.slot(0).unwrap();
            let output = if in_place {
                input
            } else {
                arena.slot(1).unwrap()
            };
            let write = arena
                .prepare_io(&[PortAccess::Write {
                    port: 0,
                    slot: input,
                }])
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
            let mut subscriber = None;
            let mut last_reduction = 0.0;
            for block in 0..4 {
                if block == 1 || block == 3 {
                    subscriber = Some(bus.subscribe(&topic, Default::default()).unwrap());
                }
                if block == 2 {
                    subscriber = None;
                }
                host.begin_block();
                let ctx = ProcessContext {
                    timeline_epoch: 1,
                    timeline_start: block * 4,
                    frames: 4,
                    processing_sr: 1000.0,
                };
                for enabled in [false, true] {
                    arena
                        .with_io(&write, 0..4, |io| {
                            let ProcessIo::Separate { mut outputs, .. } = io else {
                                panic!()
                            };
                            for channel in outputs.get_mut(0).unwrap().channels_mut() {
                                channel.fill(S::from_f64(1.0));
                            }
                        })
                        .unwrap();
                    arena
                        .with_io(&io, 0..4, |io| {
                            if enabled {
                                compressor.process(
                                    &ctx,
                                    io,
                                    parameters.view(&params),
                                    host.scope(&op).into(),
                                );
                            } else {
                                baseline.process(
                                    &ctx,
                                    io,
                                    parameters.view(&params),
                                    crate::signal::ProcessSignals::empty(&mut ()),
                                );
                            }
                        })
                        .unwrap();
                }
                let reduction = compressor.published_reduction_db();
                assert!((reduction - baseline.published_reduction_db()).abs() <= 1e-12);
                assert_eq!(
                    compressor.envelopes[0].hold_elapsed_frames,
                    baseline.envelopes[0].hold_elapsed_frames
                );
                assert!(reduction > last_reduction);
                last_reduction = reduction;
                crate::test_support::pump(&mut bus);
                if let Some(reader) = &mut subscriber {
                    assert_eq!(reader.read_latest().unwrap().value, reduction as f32);
                }
                assert_eq!(
                    topic.stats().attempts,
                    if block < 1 {
                        0
                    } else if block < 3 {
                        1
                    } else {
                        2
                    }
                );
            }
        }
        for in_place in [false, true] {
            check::<f32>(in_place);
            check::<f64>(in_place);
        }
    }

    /// Renders one loud 4-frame block through a paired compressor whose
    /// requested source and feed connection are the matrix cell, and returns
    /// the effective source the real signal bus delivered plus the reduction
    /// reading of the same block, so every cell proves both topics publish.
    /// The wired feed is the hand-built two-input IO of the sidechain tests
    /// (R-cz); the graph-level sidechain edge is covered by
    /// `tests/compiler/dynamics_sidechain.rs`.
    fn paired_matrix_cell<S: ProcessingSample>(
        requested: SidechainSource,
        feed: bool,
    ) -> (EffectiveSource, f32) {
        let mut bus = Bus::new(Default::default()).unwrap();
        let reduction_topic = bus
            .register_latest_value("compressor/matrix/reduction", 0.0_f32)
            .unwrap();
        let source_topic = bus
            .register_latest_value("compressor/matrix/source", EffectiveSource::Internal)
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
        // Hard knee with instant attack/release reads off one settled frame;
        // a loud detection signal ducks the full 9 dB.
        let settings = CompressorSettings {
            threshold_db: -12.0,
            knee_db: 0.0,
            attack_ms: 0.0,
            release_ms: 0.0,
            sidechain: SidechainSettings {
                source: requested,
                ..SidechainSettings::default()
            },
            ..CompressorSettings::default()
        };
        let (_, parameters) = parameter_channel(
            Compressor::parameters(ProcessorId(1), settings).to_vec(),
            1,
            1,
            4,
            64,
        )
        .unwrap();
        let params = parameters.bindings(ProcessorId(1));
        let mut compressor = Compressor::with_signals(
            2,
            DynamicsPublishers {
                reduction,
                effective_source: source,
            },
        );
        let mut layouts = vec![
            BufferSlotLayout {
                channels: 2,
                capacity_frames: 4,
            },
            BufferSlotLayout {
                channels: 2,
                capacity_frames: 4,
            },
        ];
        if feed {
            layouts.push(BufferSlotLayout {
                channels: 1,
                capacity_frames: 4,
            });
        }
        let mut arena = BufferArena::<S>::new(&layouts, 4096).unwrap();
        let input = arena.slot(0).unwrap();
        fill_loudness(&mut arena, input, 1.0);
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
        if feed {
            let feed_slot = arena.slot(2).unwrap();
            fill_loudness(&mut arena, feed_slot, 1.0);
            ports.push(PortAccess::Read {
                port: 1,
                slot: feed_slot,
            });
        }
        let io = arena.prepare_io(&ports).unwrap();
        RtProcessor::<S>::validate_io(&compressor, &io).unwrap();
        RtProcessor::<S>::validate_parameters(&compressor, parameters.view(&params)).unwrap();
        let mut reduction_reader = bus.subscribe(&reduction_topic, Default::default()).unwrap();
        let mut source_reader = bus.subscribe(&source_topic, Default::default()).unwrap();
        host.begin_block();
        let ctx = ProcessContext {
            timeline_epoch: 1,
            timeline_start: 0,
            frames: 4,
            processing_sr: 1000.0,
        };
        arena
            .with_io(&io, 0..4, |io| {
                compressor.process(&ctx, io, parameters.view(&params), host.scope(&op).into())
            })
            .unwrap();
        crate::test_support::pump(&mut bus);
        let observed = source_reader.read_latest().unwrap().value;
        let reduction_read = reduction_reader.read_latest().unwrap().value;
        (observed, reduction_read)
    }

    /// R-cz: the full requested-source × feed matrix through the real signal
    /// bus. A red here means the selection rule leaked into the publish path
    /// or the conditioner's observation diverged from the detector's view.
    #[test]
    fn the_effective_source_matrix_tracks_the_requested_source_and_the_feed() {
        fn check<S: ProcessingSample>() {
            for (requested, feed, expected) in [
                (SidechainSource::Internal, false, EffectiveSource::Internal),
                (SidechainSource::Internal, true, EffectiveSource::Internal),
                (SidechainSource::Auto, false, EffectiveSource::Internal),
                (SidechainSource::Auto, true, EffectiveSource::External),
                (
                    SidechainSource::External,
                    false,
                    EffectiveSource::ExternalSilent,
                ),
                (SidechainSource::External, true, EffectiveSource::External),
            ] {
                let (observed, reduction) = paired_matrix_cell::<S>(requested, feed);
                assert_eq!(observed, expected, "{requested:?} with feed={feed}");
                // The same block's reduction proves the cell is alive on both
                // topics: a loud detection signal ducks 9 dB, silence ducks 0.
                let expected_reduction = if expected == EffectiveSource::ExternalSilent {
                    0.0
                } else {
                    9.0
                };
                assert_eq!(
                    reduction, expected_reduction,
                    "reduction for {requested:?} with feed={feed}"
                );
            }
        }
        check::<f64>();
        check::<f32>();
    }

    /// R-cx: no subscriber, no attempt — and subscribing turns exactly one
    /// attempt per block on and off again, while the reduction topic keeps
    /// publishing throughout.
    #[test]
    fn the_effective_source_publishes_only_while_subscribed() {
        let mut bus = Bus::new(Default::default()).unwrap();
        let reduction_topic = bus
            .register_latest_value("compressor/demand/reduction", 0.0_f32)
            .unwrap();
        let source_topic = bus
            .register_latest_value("compressor/demand/source", EffectiveSource::Internal)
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
        let mut compressor = Compressor::with_signals(
            2,
            DynamicsPublishers {
                reduction,
                effective_source: source,
            },
        );
        let (_, parameters) = parameter_channel(
            Compressor::parameters(ProcessorId(1), CompressorSettings::default()).to_vec(),
            1,
            1,
            4,
            64,
        )
        .unwrap();
        let params = parameters.bindings(ProcessorId(1));
        let mut arena = BufferArena::<f64>::new(
            &[
                BufferSlotLayout {
                    channels: 2,
                    capacity_frames: 4,
                },
                BufferSlotLayout {
                    channels: 2,
                    capacity_frames: 4,
                },
            ],
            4096,
        )
        .unwrap();
        let input = arena.slot(0).unwrap();
        fill_loudness(&mut arena, input, 1.0);
        let io = two_channel_io(&mut arena);
        // Block 1: only the reduction has a subscriber. A red attempt count
        // on the source topic means its publish ignored demand.
        let _reduction_reader = bus.subscribe(&reduction_topic, Default::default()).unwrap();
        host.begin_block();
        let ctx = ProcessContext {
            timeline_epoch: 1,
            timeline_start: 0,
            frames: 4,
            processing_sr: 1000.0,
        };
        arena
            .with_io(&io, 0..4, |io| {
                compressor.process(&ctx, io, parameters.view(&params), host.scope(&op).into())
            })
            .unwrap();
        crate::test_support::pump(&mut bus);
        assert_eq!(source_topic.stats().attempts, 0);
        assert_eq!(reduction_topic.stats().attempts, 1);
        // Block 2: the subscription turns the topic on, exactly once.
        let mut source_reader = bus.subscribe(&source_topic, Default::default()).unwrap();
        host.begin_block();
        let ctx = ProcessContext {
            timeline_start: 4,
            ..ctx
        };
        arena
            .with_io(&io, 0..4, |io| {
                compressor.process(&ctx, io, parameters.view(&params), host.scope(&op).into())
            })
            .unwrap();
        crate::test_support::pump(&mut bus);
        assert_eq!(source_topic.stats().attempts, 1);
        assert_eq!(reduction_topic.stats().attempts, 2);
        assert_eq!(
            source_reader.read_latest().unwrap().value,
            EffectiveSource::Internal
        );
        // Block 3: dropping the subscription stops the attempts again.
        drop(source_reader);
        host.begin_block();
        let ctx = ProcessContext {
            timeline_start: 8,
            ..ctx
        };
        arena
            .with_io(&io, 0..4, |io| {
                compressor.process(&ctx, io, parameters.view(&params), host.scope(&op).into())
            })
            .unwrap();
        crate::test_support::pump(&mut bus);
        assert_eq!(source_topic.stats().attempts, 1);
        assert_eq!(reduction_topic.stats().attempts, 3);
    }

    /// R-cx: the two topics ride one kernel without crossing, and the
    /// reduction reading stays bit-identical to a reduction-only twin driven
    /// with the same inputs — the paired publication added nothing to it.
    #[test]
    fn the_paired_topics_read_independently_and_match_the_reduction_only_kernel() {
        fn check<S: ProcessingSample>() {
            let settings = CompressorSettings {
                threshold_db: -12.0,
                knee_db: 0.0,
                attack_ms: 0.0,
                release_ms: 0.0,
                ..CompressorSettings::default()
            };
            let mut bus = Bus::new(Default::default()).unwrap();
            let reduction_topic = bus
                .register_latest_value("compressor/paired/reduction", 0.0_f32)
                .unwrap();
            let source_topic = bus
                .register_latest_value("compressor/paired/source", EffectiveSource::Internal)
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
            let (_, parameters) = parameter_channel(
                Compressor::parameters(ProcessorId(1), settings).to_vec(),
                1,
                1,
                4,
                64,
            )
            .unwrap();
            let params = parameters.bindings(ProcessorId(1));
            let mut compressor = Compressor::with_signals(
                2,
                DynamicsPublishers {
                    reduction,
                    effective_source: source,
                },
            );
            let mut arena = BufferArena::<S>::new(
                &[
                    BufferSlotLayout {
                        channels: 2,
                        capacity_frames: 4,
                    },
                    BufferSlotLayout {
                        channels: 2,
                        capacity_frames: 4,
                    },
                ],
                4096,
            )
            .unwrap();
            let input = arena.slot(0).unwrap();
            fill_loudness(&mut arena, input, 1.0);
            let io = two_channel_io(&mut arena);

            // The twin runs the reduction-only entry on its own bus, with
            // identical settings and inputs.
            let mut twin_bus = Bus::new(Default::default()).unwrap();
            let twin_topic = twin_bus
                .register_latest_value("compressor/twin/reduction", 0.0_f32)
                .unwrap();
            let (twin_control, mut twin_host) = twin_bus.create_host(2).unwrap();
            let twin_key = twin_control.new_binding().unwrap();
            let twin_publisher = twin_control.prepare(&twin_topic, twin_key).unwrap();
            let twin_update = twin_control
                .prepare_update(&[twin_publisher.erase()])
                .unwrap();
            let twin_op = twin_update.op_bindings(twin_key).unwrap();
            drop(twin_host.activate(twin_update).unwrap());
            let (_, twin_parameters) = parameter_channel(
                Compressor::parameters(ProcessorId(1), settings).to_vec(),
                1,
                1,
                4,
                64,
            )
            .unwrap();
            let twin_params = twin_parameters.bindings(ProcessorId(1));
            let mut twin = Compressor::with_signal(2, twin_publisher);
            let mut twin_arena = BufferArena::<S>::new(
                &[
                    BufferSlotLayout {
                        channels: 2,
                        capacity_frames: 4,
                    },
                    BufferSlotLayout {
                        channels: 2,
                        capacity_frames: 4,
                    },
                ],
                4096,
            )
            .unwrap();
            let twin_input = twin_arena.slot(0).unwrap();
            fill_loudness(&mut twin_arena, twin_input, 1.0);
            let twin_io = two_channel_io(&mut twin_arena);

            let mut reduction_reader = bus.subscribe(&reduction_topic, Default::default()).unwrap();
            let mut source_reader = bus.subscribe(&source_topic, Default::default()).unwrap();
            let mut twin_reader = twin_bus.subscribe(&twin_topic, Default::default()).unwrap();
            for (block, level) in [1.0, 0.01, 1.0].into_iter().enumerate() {
                // Moving the input level makes the reduction reading travel,
                // so both subscriptions must deliver fresh payloads.
                fill_loudness(&mut arena, input, level);
                fill_loudness(&mut twin_arena, twin_input, level);
                host.begin_block();
                twin_host.begin_block();
                let ctx = ProcessContext {
                    timeline_epoch: 1,
                    timeline_start: block as u64 * 4,
                    frames: 4,
                    processing_sr: 1000.0,
                };
                arena
                    .with_io(&io, 0..4, |io| {
                        compressor.process(
                            &ctx,
                            io,
                            parameters.view(&params),
                            host.scope(&op).into(),
                        )
                    })
                    .unwrap();
                twin_arena
                    .with_io(&twin_io, 0..4, |io| {
                        twin.process(
                            &ctx,
                            io,
                            twin_parameters.view(&twin_params),
                            twin_host.scope(&twin_op).into(),
                        )
                    })
                    .unwrap();
                crate::test_support::pump(&mut bus);
                crate::test_support::pump(&mut twin_bus);
                let paired = reduction_reader.read_latest().unwrap();
                let twin_read = twin_reader.read_latest().unwrap();
                // Bit-exact f32: an implementation that let the source
                // publication perturb the reduction (reordered demand checks,
                // shared scratch) fails here first.
                assert_eq!(paired.value, twin_read.value, "block {block}");
                assert_eq!(
                    source_reader.read_latest().unwrap().value,
                    EffectiveSource::Internal,
                    "block {block}"
                );
            }
        }
        check::<f64>();
        check::<f32>();
    }

    /// R-cx: the binding list is `[reduction, effective_source]` for the
    /// paired entry, reduction alone for the frozen old entry, and empty
    /// without signals. Order is the plan-swap compatibility contract.
    #[test]
    fn signal_bindings_keep_the_fixed_paired_order() {
        let mut bus = Bus::new(Default::default()).unwrap();
        let reduction_topic = bus
            .register_latest_value("compressor/bindings/reduction", 0.0_f32)
            .unwrap();
        let source_topic = bus
            .register_latest_value("compressor/bindings/source", EffectiveSource::Internal)
            .unwrap();
        let (control, _host) = bus.create_host(2).unwrap();
        // Each instance binds the same topics under its own key, so their
        // binding schemas are directly comparable.
        let single = control
            .prepare(&reduction_topic, control.new_binding().unwrap())
            .unwrap();
        let reduction = control
            .prepare(&reduction_topic, control.new_binding().unwrap())
            .unwrap();
        let source = control
            .prepare(&source_topic, control.new_binding().unwrap())
            .unwrap();
        let reduction_binding = single.erase();

        assert_eq!(
            RtProcessor::<f64>::signal_bindings(&Compressor::new(2)).len(),
            0
        );

        let single = Compressor::with_signal(2, single);
        let single = RtProcessor::<f64>::signal_bindings(&single);
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].schema(), reduction_binding.schema());

        let source_binding = source.erase();
        let paired = Compressor::with_signals(
            2,
            DynamicsPublishers {
                reduction,
                effective_source: source,
            },
        );
        let paired = RtProcessor::<f64>::signal_bindings(&paired);
        assert_eq!(paired.len(), 2);
        // The paired order is reduction first, effective source second: a
        // red match here breaks the plan-swap compatibility contract.
        assert_eq!(paired[0].schema(), reduction_binding.schema());
        assert_eq!(paired[1].schema(), source_binding.schema());
    }
}
