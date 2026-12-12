use super::super::{ProcessContext, ProcessorError, RtProcessor};
use super::MAX_CHANNELS;
use super::dynamics::{float_specs, resolve_float, validate_linked_io};
use crate::{
    buffer::{FrameIo, PreparedIo, ProcessIo},
    control::{FloatRamp, ParamDomain, ParamSpec, ProcessParameters},
    sample::ProcessingSample,
};
use moiren_core::protocol::{ParamValue, ParameterId, ProcessorId};

// Wider than the EQ module so the sidechain conditioner (a builtin sibling)
// can borrow the Butterworth cut kernel; the math stays private to this tree.
pub(in crate::processor::builtin) mod filter;
use filter::{Coefficients, State};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum EqShape {
    #[default]
    Bell,
    LowShelf,
    HighShelf,
    LowCut,
    HighCut,
    Notch,
    BandPass,
    TiltShelf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum EqSlope {
    Db6,
    #[default]
    Db12,
    Db24,
    Db36,
    Db48,
}

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EqBand {
    pub id: u8,
    pub shape: EqShape,
    pub slope: EqSlope,
    pub enabled: bool,
    pub frequency_hz: f64,
    pub gain_db: f64,
    pub q: f64,
}

impl Default for EqBand {
    fn default() -> Self {
        Self {
            id: 0,
            shape: EqShape::Bell,
            slope: EqSlope::Db12,
            enabled: true,
            frequency_hz: 1_000.0,
            gain_db: 0.0,
            q: 1.0,
        }
    }
}

impl EqBand {
    pub fn gain_adjustable(&self) -> bool {
        matches!(
            self.shape,
            EqShape::Bell | EqShape::LowShelf | EqShape::HighShelf | EqShape::TiltShelf
        )
    }

    /// Stationary response of this band at the supplied processing rate.
    pub fn magnitude_db(&self, sample_rate: f64, freq_hz: f64) -> f64 {
        Coefficients::new(*self, sample_rate).magnitude_db(sample_rate, freq_hz)
    }

    fn values(self) -> [f64; 3] {
        [self.frequency_hz, self.gain_db, self.q]
    }

    fn set_values(&mut self, [frequency_hz, gain_db, q]: [f64; 3]) {
        self.frequency_hz = frequency_hz;
        self.gain_db = gain_db;
        self.q = q;
    }

    fn parameter_ids(self) -> [ParameterId; 3] {
        [Eq::frequency(self.id), Eq::gain(self.id), Eq::q(self.id)]
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EqSettings {
    pub bands: Vec<EqBand>,
}

impl Default for EqSettings {
    fn default() -> Self {
        Self {
            bands: vec![EqBand::default()],
        }
    }
}

impl EqSettings {
    /// Stationary magnitude of the cascade. Disabled bands contribute 0 dB.
    pub fn magnitude_db(&self, sample_rate: f64, freq_hz: f64) -> f64 {
        self.bands
            .iter()
            .map(|band| band.magnitude_db(sample_rate, freq_hz))
            .sum()
    }

    pub(crate) fn contains_parameter(&self, id: ParameterId) -> bool {
        self.bands
            .iter()
            .any(|band| band.parameter_ids().contains(&id))
    }

    pub(crate) fn validate(&self) -> Result<(), ProcessorError> {
        if self.bands.len() > Eq::MAX_BANDS {
            return Err(ProcessorError::InvalidParameterDomain);
        }
        let mut seen = [false; Eq::MAX_BANDS];
        for band in &self.bands {
            let present = seen
                .get_mut(usize::from(band.id))
                .ok_or(ProcessorError::InvalidParameterDomain)?;
            if *present
                || !band
                    .values()
                    .into_iter()
                    .zip(Eq::DOMAINS)
                    .all(|(value, (min, max))| (min..=max).contains(&value))
            {
                return Err(ProcessorError::InvalidParameterDomain);
            }
            *present = true;
        }
        Ok(())
    }
}

#[derive(Debug)]
struct RuntimeBand {
    config: EqBand,
    states: Box<[[State; 4]]>,
    coefficients: Coefficients,
    cached: Option<([f64; 3], f64)>,
}

impl RuntimeBand {
    fn update(&mut self, values: [f64; 3], sample_rate: f64) {
        let key = (values, sample_rate);
        if self.cached != Some(key) {
            self.config.set_values(values);
            self.coefficients = Coefficients::new(self.config, sample_rate);
            self.cached = Some(key);
        }
    }
}

/// Multiband parametric EQ. Each enabled band owns a cascade of filter sections
/// with independent state per channel, all allocated during preparation.
#[derive(Debug)]
pub struct Eq {
    layout: Box<[EqBand]>,
    active: Box<[RuntimeBand]>,
    channels: usize,
}

impl Eq {
    pub const MAX_BANDS: usize = 24;
    const DOMAINS: [(f64, f64); 3] = [(20.0, 20_000.0), (-24.0, 24.0), (0.1, 20.0)];

    pub const fn frequency(id: u8) -> ParameterId {
        ParameterId(id as u32 * 3)
    }

    pub const fn gain(id: u8) -> ParameterId {
        ParameterId(Self::frequency(id).0 + 1)
    }

    pub const fn q(id: u8) -> ParameterId {
        ParameterId(Self::frequency(id).0 + 2)
    }

    pub fn new() -> Self {
        Self::default()
    }

    pub fn parameters(id: ProcessorId, settings: &EqSettings) -> Vec<ParamSpec> {
        settings
            .bands
            .iter()
            .flat_map(|band| {
                let mut specs = float_specs(id, &Self::DOMAINS, band.values());
                for (spec, parameter) in specs.iter_mut().zip(band.parameter_ids()) {
                    spec.key.parameter = parameter;
                }
                specs
            })
            .collect()
    }

    pub fn prepare(
        channels: usize,
        id: ProcessorId,
        settings: &EqSettings,
    ) -> Result<(Self, Vec<ParamSpec>), ProcessorError> {
        settings.validate()?;
        if !(1..=MAX_CHANNELS).contains(&channels) {
            return Err(ProcessorError::InvalidIo);
        }
        Ok((
            Self::for_layout(channels, settings),
            Self::parameters(id, settings),
        ))
    }

    pub(crate) fn for_layout(channels: usize, settings: &EqSettings) -> Self {
        let active = settings
            .bands
            .iter()
            .filter(|band| band.enabled)
            .map(|&band| RuntimeBand {
                config: band,
                states: vec![[State::default(); 4]; channels].into_boxed_slice(),
                coefficients: Coefficients::default(),
                cached: None,
            })
            .collect();
        Self {
            layout: settings.bands.clone().into_boxed_slice(),
            active,
            channels,
        }
    }

    pub(crate) fn resolve_settings(
        settings: &EqSettings,
        mut intent: impl FnMut(ParameterId, ParamValue) -> ParamValue,
    ) -> EqSettings {
        let mut resolved = settings.clone();
        for band in &mut resolved.bands {
            let ids = band.parameter_ids();
            let values = band.values();
            band.set_values(std::array::from_fn(|i| {
                resolve_float(&mut intent, ids[i], values[i])
            }));
        }
        resolved
    }

    fn process_linked<S: ProcessingSample, Io: FrameIo<S>>(
        &mut self,
        io: &mut Io,
        params: ProcessParameters<'_>,
        sample_rate: f64,
    ) {
        let mut moving = [None; Self::MAX_BANDS];
        let mut any_moving = false;
        for (band, moving) in self.active.iter_mut().zip(&mut moving) {
            let ramps = band
                .config
                .parameter_ids()
                .map(|id| params.float(id).expect("validated EQ parameter"));
            match ramps.map(FloatRamp::constant_value) {
                [Some(frequency), Some(gain), Some(q)] => {
                    band.update([frequency, gain, q], sample_rate)
                }
                _ => {
                    *moving = Some(ramps);
                    any_moving = true;
                }
            }
        }
        for frame in 0..io.frames() {
            if any_moving {
                for (band, ramps) in self.active.iter_mut().zip(moving.iter()) {
                    if let Some(ramps) = ramps {
                        band.update(ramps.map(|ramp| ramp.sample(frame)), sample_rate);
                    }
                }
            }
            for channel in 0..io.channel_count() {
                let mut value = io.read(channel, frame).to_f64();
                for band in &mut self.active {
                    value = band.coefficients.process(&mut band.states[channel], value);
                }
                io.write(channel, frame, S::from_f64(value));
            }
        }
    }
}

impl Default for Eq {
    fn default() -> Self {
        Self::for_layout(MAX_CHANNELS, &EqSettings::default())
    }
}

impl<S: ProcessingSample> RtProcessor<S> for Eq {
    fn state_layout(&self) -> Box<[u8]> {
        self.layout
            .iter()
            .flat_map(|band| {
                [
                    band.id,
                    band.shape as u8,
                    u8::from(band.enabled),
                    if matches!(band.shape, EqShape::LowCut | EqShape::HighCut) {
                        band.slope as u8
                    } else {
                        0
                    },
                ]
            })
            .collect()
    }

    fn transport_interchangeable(&self) -> bool {
        true
    }

    fn validate_io(&self, io: &PreparedIo) -> Result<(), ProcessorError> {
        validate_linked_io(io)?;
        if io
            .input_channels(0)
            .is_some_and(|width| width <= self.channels)
        {
            Ok(())
        } else {
            Err(ProcessorError::InvalidIo)
        }
    }

    fn validate_parameters(&self, params: ProcessParameters<'_>) -> Result<(), ProcessorError> {
        for band in &self.layout {
            for (id, (supported_min, supported_max)) in
                band.parameter_ids().into_iter().zip(Self::DOMAINS)
            {
                if params.float(id).is_none() {
                    return Err(ProcessorError::MissingParameter);
                }
                match params.domain(id) {
                    Some(ParamDomain::Float { min, max })
                        if min >= supported_min && max <= supported_max && min <= max => {}
                    _ => return Err(ProcessorError::InvalidParameterDomain),
                }
            }
        }
        Ok(())
    }

    fn process(
        &mut self,
        ctx: &ProcessContext,
        io: ProcessIo<'_, S>,
        params: ProcessParameters<'_>,
        _signals: crate::signal::ProcessSignals<'_>,
    ) {
        linked_io!(io, self, "EQ", params, ctx.processing_sr)
    }
}
