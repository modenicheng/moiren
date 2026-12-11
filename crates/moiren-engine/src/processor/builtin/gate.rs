use super::super::{ProcessContext, ProcessorError, RtProcessor};
use super::MAX_CHANNELS;
use super::dynamics::{
    ReductionSignal, db_to_gain, float_specs, resolve_bool, resolve_float, resolve_int,
    sanitize_sample_rate, smooth, validate_float_domains, validate_sidechain_io,
};
use super::sidechain::{FREQUENCY_RANGE, SidechainSettings, SidechainSource};
use crate::{
    buffer::{FrameIo, PreparedIo, ProcessIo},
    control::{ParamDomain, ParamSpec, ProcessParameters},
    sample::ProcessingSample,
};
use moiren_core::protocol::{ParamValue, ParameterId, ParameterKey, ProcessorId};
use moiren_signal::{ErasedBinding, LatestValue, PreparedPublisher};

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GateSettings {
    pub threshold_db: f64,
    pub attack_ms: f64,
    pub release_ms: f64,
    pub hold_ms: f64,
    pub range_db: f64,
    /// Expander slope: 100 is the hard gate, lower values close continuously.
    pub ratio: f64,
    /// Soft-knee width in dB around the threshold; 0 keeps the hard knee.
    pub knee_db: f64,
    /// Duck (invert) mode: attenuate while the detector is open instead of
    /// while it is closed.
    pub duck: bool,
    /// Sidechain detection conditioning. Defaults keep the pre-sidechain
    /// kernel behaviour, so the frame loop reads them without changing a
    /// single sample.
    pub sidechain: SidechainSettings,
}

impl Default for GateSettings {
    fn default() -> Self {
        Self {
            threshold_db: -40.0,
            attack_ms: 1.0,
            release_ms: 100.0,
            hold_ms: 10.0,
            range_db: -80.0,
            ratio: 100.0,
            knee_db: 0.0,
            duck: false,
            sidechain: SidechainSettings::default(),
        }
    }
}

/// Linked peak gate with a fixed state budget independent of the channel count;
/// construction fixes the main-IO channel budget that [`Gate::validate_io`]
/// enforces (expander envelopes arrive with the sidechain frame loop).
#[derive(Debug)]
pub struct Gate {
    channels: usize,
    envelope: f64,
    gain: f64,
    hold_elapsed_frames: u64,
    open: bool,
    initialized: bool,
    signal: Option<ReductionSignal>,
}

impl Gate {
    pub const THRESHOLD: ParameterId = ParameterId(0);
    pub const ATTACK: ParameterId = ParameterId(1);
    pub const RELEASE: ParameterId = ParameterId(2);
    pub const HOLD: ParameterId = ParameterId(3);
    pub const RANGE: ParameterId = ParameterId(4);
    // Expander schema (design 27): the continuous slope, the knee width and
    // the invert switch; ratio 100, knee 0 and off is today's hard gate.
    pub const RATIO: ParameterId = ParameterId(5);
    pub const KNEE: ParameterId = ParameterId(6);
    pub const DUCK: ParameterId = ParameterId(7);
    // Sidechain schema (design 27): the discrete source, the audition and
    // filter switches, the filter frequencies and the stereo-link amount.
    pub const SC_SOURCE: ParameterId = ParameterId(8);
    pub const SC_AUDITION: ParameterId = ParameterId(9);
    pub const SC_HPF_ENABLED: ParameterId = ParameterId(10);
    pub const SC_HPF_FREQ: ParameterId = ParameterId(11);
    pub const SC_LPF_ENABLED: ParameterId = ParameterId(12);
    pub const SC_LPF_FREQ: ParameterId = ParameterId(13);
    pub const SC_LINK: ParameterId = ParameterId(14);

    const DOMAINS: [(f64, f64); 7] = [
        (-120.0, 0.0),
        (0.0, 5_000.0),
        (0.0, 5_000.0),
        (0.0, 5_000.0),
        (-120.0, 0.0),
        (1.0, 100.0),
        (0.0, 60.0),
    ];

    /// Fixes the main-IO channel budget. Panics when the budget leaves the
    /// built-in channel range: `prepare` is the validating entry for lowering,
    /// so direct construction with an out-of-range budget is caller misuse.
    pub fn new(channels: usize) -> Self {
        assert!(
            (1..=MAX_CHANNELS).contains(&channels),
            "gate channel budget must be within 1..=MAX_CHANNELS"
        );
        Self {
            channels,
            envelope: 0.0,
            gain: 1.0,
            hold_elapsed_frames: 0,
            open: false,
            initialized: false,
            signal: None,
        }
    }

    /// Prepares optional publication of the detector's positive dB attenuation.
    pub(crate) fn with_signal(
        channels: usize,
        publisher: PreparedPublisher<LatestValue<f32>>,
    ) -> Self {
        Self {
            signal: Some(ReductionSignal::new(publisher)),
            ..Self::new(channels)
        }
    }

    /// The fixed schema: IDs 0–6 are the bounded floats of `DOMAINS`, 7 is the
    /// invert switch and 8–14 carry the sidechain settings (source, audition,
    /// filters, link), whose Float domains reuse the conditioner's own
    /// frequency range so the published table cannot drift from the validated
    /// settings domain. Invalid initial settings are rejected by
    /// parameter_channel before a processor can enter render.
    pub fn parameters(id: ProcessorId, settings: GateSettings) -> [ParamSpec; 15] {
        let floats = float_specs(
            id,
            &Self::DOMAINS,
            [
                settings.threshold_db,
                settings.attack_ms,
                settings.release_ms,
                settings.hold_ms,
                settings.range_db,
                settings.ratio,
                settings.knee_db,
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
        let discrete = [
            spec(
                Self::DUCK,
                ParamDomain::Bool,
                ParamValue::Bool(settings.duck),
            ),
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
                discrete[index - floats.len()]
            }
        })
    }

    /// Preparation entry used by node lowering:
    /// the kernel and its parameter schema come from one call, so a prepared
    /// kernel and its table cannot drift apart. The signal-publishing variant
    /// (`with_signal`) replaces only the kernel, never this schema.
    pub fn prepare(
        channels: usize,
        id: ProcessorId,
        settings: GateSettings,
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
    /// result feeds both the default kernel construction and [`Gate::parameters`].
    pub(crate) fn resolve_settings(
        settings: GateSettings,
        mut intent: impl FnMut(ParameterId, ParamValue) -> ParamValue,
    ) -> GateSettings {
        let sidechain = settings.sidechain;
        GateSettings {
            threshold_db: resolve_float(&mut intent, Self::THRESHOLD, settings.threshold_db),
            attack_ms: resolve_float(&mut intent, Self::ATTACK, settings.attack_ms),
            release_ms: resolve_float(&mut intent, Self::RELEASE, settings.release_ms),
            hold_ms: resolve_float(&mut intent, Self::HOLD, settings.hold_ms),
            range_db: resolve_float(&mut intent, Self::RANGE, settings.range_db),
            ratio: resolve_float(&mut intent, Self::RATIO, settings.ratio),
            knee_db: resolve_float(&mut intent, Self::KNEE, settings.knee_db),
            duck: resolve_bool(&mut intent, Self::DUCK, settings.duck),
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

    fn process_frame(&mut self, peak: f64, settings: GateSettings, sample_rate: f64) -> f64 {
        // The expander, duck and sidechain fields ride along unread: the
        // frame loop adopts them with the sidechain frame loop (S3a-5b).
        let GateSettings {
            threshold_db,
            attack_ms,
            release_ms,
            hold_ms,
            range_db,
            ..
        } = settings;
        let sample_rate = sanitize_sample_rate(sample_rate);
        if !self.initialized {
            self.gain = db_to_gain(range_db);
            self.initialized = true;
        }
        if peak >= self.envelope {
            self.envelope = smooth(self.envelope, peak, attack_ms, sample_rate);
        } else {
            self.envelope = smooth(self.envelope, peak, release_ms, sample_rate);
        }
        let threshold = db_to_gain(threshold_db);
        if self.envelope >= threshold {
            self.open = true;
            self.hold_elapsed_frames = 0;
        } else if self.open {
            let hold_frames = (hold_ms * sample_rate / 1_000.0).ceil() as u64;
            if self.hold_elapsed_frames < hold_frames {
                self.hold_elapsed_frames = self.hold_elapsed_frames.saturating_add(1);
            } else {
                self.open = false;
            }
        }
        let target = if self.open { 1.0 } else { db_to_gain(range_db) };
        let time = if target > self.gain {
            attack_ms
        } else {
            release_ms
        };
        self.gain = smooth(self.gain, target, time, sample_rate);
        self.gain
    }
    /// One kernel for both transports: the detector reads the whole input
    /// frame before any channel of it is written.
    fn process_linked<S: ProcessingSample, Io: FrameIo<S>>(
        &mut self,
        io: &mut Io,
        params: &ProcessParameters<'_>,
        sample_rate: f64,
    ) {
        let threshold = params
            .float(Self::THRESHOLD)
            .expect("validated gate threshold");
        let attack = params.float(Self::ATTACK).expect("validated gate attack");
        let release = params.float(Self::RELEASE).expect("validated gate release");
        let hold = params.float(Self::HOLD).expect("validated gate hold");
        let range = params.float(Self::RANGE).expect("validated gate range");
        for frame in 0..io.frames() {
            let peak = (0..io.channel_count()).fold(0.0_f64, |peak, channel| {
                peak.max(io.read(channel, frame).abs())
            });
            let gain = self.process_frame(
                peak,
                GateSettings {
                    threshold_db: threshold.sample(frame),
                    attack_ms: attack.sample(frame),
                    release_ms: release.sample(frame),
                    hold_ms: hold.sample(frame),
                    range_db: range.sample(frame),
                    ..GateSettings::default()
                },
                sample_rate,
            );
            for channel in 0..io.channel_count() {
                io.write(channel, frame, S::from_f64(io.read(channel, frame) * gain));
            }
        }
    }
}

impl<S: ProcessingSample> RtProcessor<S> for Gate {
    fn signal_bindings(&self) -> &[ErasedBinding] {
        ReductionSignal::bindings(&self.signal)
    }

    fn validate_io(&self, io: &PreparedIo) -> Result<(), ProcessorError> {
        // The sidechain contract admits the optional detection feed; the
        // budget prepared at construction caps the main width (Eq precedent).
        validate_sidechain_io(io)?;
        if io
            .input_channels(0)
            .is_some_and(|width| width <= self.channels)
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
        for index in 0..7 {
            params
                .float(ParameterId(index))
                .ok_or(ProcessorError::MissingParameter)?;
        }
        validate_float_domains(&params, &Self::DOMAINS)?;
        // Discrete shapes must match exactly: the invert switch is a Bool, the
        // source is an Int over the three requestable sources. The sidechain
        // Float domains must fit the same supported ranges the parameter
        // table publishes, mirroring `validate_float_domains`.
        for (id, expected) in [
            (Self::DUCK, ParamDomain::Bool),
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
        linked_io!(io, self, "gate", &params, ctx.processing_sr);
        if ctx.frames != 0
            && let Some(signal) = &self.signal
        {
            signal.publish(signals, || (-20.0 * self.gain.log10()).max(0.0) as f32);
        }
    }
}
