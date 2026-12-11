use super::super::{ProcessContext, ProcessorError, RtProcessor};
use super::MAX_CHANNELS;
use super::dynamics::{
    ReductionSignal, db_to_gain, float_specs, resolve_bool, resolve_float, resolve_int,
    sanitize_sample_rate, smooth, validate_float_domains, validate_sidechain_io,
};
use super::sidechain::{FREQUENCY_RANGE, SidechainSettings, SidechainSource};
use crate::{
    buffer::{FrameIo, PreparedIo, ProcessIo},
    control::{FloatRamp, ParamDomain, ParamSpec, ProcessParameters},
    sample::ProcessingSample,
};
use moiren_core::protocol::{ParamValue, ParameterId, ParameterKey, ProcessorId};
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

/// Zero-latency linked peak limiter. Attack is immediate; release is stateful.
/// Construction fixes the main-IO channel budget that [`Limiter::validate_io`]
/// enforces; the detection state stays the linked single scalar the
/// pre-sidechain kernel kept (the conditioner wiring lands with the frame-loop
/// task).
#[derive(Debug)]
pub struct Limiter {
    /// Main-IO channel budget fixed at construction (R-ad); the frame loop
    /// still runs one shared scalar gain.
    channels: usize,
    gain: f64,
    signal: Option<ReductionSignal>,
}

impl Limiter {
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
            channels,
            gain: 1.0,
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
    /// kernel and its table cannot drift apart. The signal-publishing variant
    /// (`with_signal`) replaces only the kernel, never this schema.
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
        let sidechain = settings.sidechain;
        LimiterSettings {
            threshold_db: resolve_float(&mut intent, Self::THRESHOLD, settings.threshold_db),
            release_ms: resolve_float(&mut intent, Self::RELEASE, settings.release_ms),
            input_gain_db: resolve_float(&mut intent, Self::INPUT_GAIN, settings.input_gain_db),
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
    /// One kernel for both transports: the linked detector reads the whole
    /// input frame before any channel of it is written.
    fn process_linked<S: ProcessingSample, Io: FrameIo<S>>(
        &mut self,
        io: &mut Io,
        threshold: FloatRamp,
        release: FloatRamp,
        input_gain: FloatRamp,
        sample_rate: f64,
    ) {
        let sample_rate = sanitize_sample_rate(sample_rate);
        for frame in 0..io.frames() {
            let input_gain = db_to_gain(input_gain.sample(frame));
            let threshold = db_to_gain(threshold.sample(frame));
            let peak = (0..io.channel_count()).fold(0.0_f64, |peak, channel| {
                peak.max(io.read(channel, frame).abs() * input_gain)
            });
            let target = if peak > threshold {
                threshold / peak
            } else {
                1.0
            };
            self.gain = if target < self.gain {
                target
            } else {
                smooth(self.gain, target, release.sample(frame), sample_rate)
            };
            for channel in 0..io.channel_count() {
                io.write(
                    channel,
                    frame,
                    S::from_f64(io.read(channel, frame) * input_gain * self.gain),
                );
            }
        }
    }
}

impl<S: ProcessingSample> RtProcessor<S> for Limiter {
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
    /// plan swap while this kernel and its scalar state migrate unchanged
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
        let threshold = params
            .float(Self::THRESHOLD)
            .expect("validated limiter threshold");
        let release = params
            .float(Self::RELEASE)
            .expect("validated limiter release");
        let input_gain = params
            .float(Self::INPUT_GAIN)
            .expect("validated limiter input gain");
        linked_io!(
            io,
            self,
            "limiter",
            threshold,
            release,
            input_gain,
            ctx.processing_sr
        );
        if ctx.frames != 0
            && let Some(signal) = &self.signal
        {
            signal.publish(signals, || (-20.0 * self.gain.log10()).max(0.0) as f32);
        }
    }
}
