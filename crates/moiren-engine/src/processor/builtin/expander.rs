//! Downward expansion, sharing the gate's detector, hold and gain smoothing.
use super::super::{ProcessContext, ProcessorError, RtProcessor};
use super::{DynamicsPublishers, Gate, GateSettings, SidechainSettings};
use crate::{
    buffer::{PreparedIo, ProcessIo},
    control::{ParamDomain, ParamSpec, ProcessParameters},
    sample::ProcessingSample,
    signal::ProcessSignals,
};
use moiren_core::protocol::{ParamValue, ParameterId, ProcessorId};
use moiren_signal::ErasedBinding;

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ExpanderSettings {
    pub threshold_db: f64,
    pub attack_ms: f64,
    pub release_ms: f64,
    pub hold_ms: f64,
    pub range_db: f64,
    pub ratio: f64,
    pub knee_db: f64,
    pub sidechain: SidechainSettings,
}

impl Default for ExpanderSettings {
    fn default() -> Self {
        Self {
            threshold_db: -40.0,
            attack_ms: 5.0,
            release_ms: 150.0,
            hold_ms: 50.0,
            range_db: -24.0,
            ratio: 2.0,
            knee_db: 6.0,
            sidechain: SidechainSettings::default(),
        }
    }
}

impl ExpanderSettings {
    fn gate(self) -> GateSettings {
        GateSettings {
            threshold_db: self.threshold_db,
            attack_ms: self.attack_ms,
            release_ms: self.release_ms,
            hold_ms: self.hold_ms,
            range_db: self.range_db,
            ratio: self.ratio,
            knee_db: self.knee_db,
            sidechain: self.sidechain,
            duck: false,
        }
    }
}

#[derive(Debug)]
pub struct Expander(Gate);

impl Expander {
    pub(crate) fn with_point(self, publisher: Option<super::PointPublisher>) -> Self {
        Self(self.0.with_point(publisher))
    }
    pub const THRESHOLD: ParameterId = Gate::THRESHOLD;
    pub const ATTACK: ParameterId = Gate::ATTACK;
    pub const RELEASE: ParameterId = Gate::RELEASE;
    pub const HOLD: ParameterId = Gate::HOLD;
    pub const RANGE: ParameterId = Gate::RANGE;
    pub const RATIO: ParameterId = Gate::RATIO;
    pub const KNEE: ParameterId = Gate::KNEE;
    pub const SC_SOURCE: ParameterId = Gate::SC_SOURCE;
    pub const SC_AUDITION: ParameterId = Gate::SC_AUDITION;
    pub const SC_HPF_ENABLED: ParameterId = Gate::SC_HPF_ENABLED;
    pub const SC_HPF_FREQ: ParameterId = Gate::SC_HPF_FREQ;
    pub const SC_LPF_ENABLED: ParameterId = Gate::SC_LPF_ENABLED;
    pub const SC_LPF_FREQ: ParameterId = Gate::SC_LPF_FREQ;
    pub const SC_LINK: ParameterId = Gate::SC_LINK;

    pub fn new(channels: usize) -> Self {
        Self(Gate::new(channels))
    }

    /// Positive target attenuation in dB. Below the knee an input drop of
    /// 1 dB gives an output drop of `ratio` dB until the range floor is met.
    pub fn target_reduction(
        level_db: f64,
        threshold_db: f64,
        ratio: f64,
        knee_db: f64,
        range_db: f64,
    ) -> f64 {
        let below = threshold_db - level_db;
        let half = knee_db * 0.5;
        if ratio <= 1.0 || below <= -half {
            return 0.0;
        }
        let distance = if below >= half {
            below
        } else {
            let x = below + half;
            x * x / (2.0 * knee_db)
        };
        ((ratio - 1.0) * distance).min(-range_db)
    }

    pub fn parameters(id: ProcessorId, settings: ExpanderSettings) -> [ParamSpec; 14] {
        let mut specs = Gate::parameters(id, settings.gate());
        specs[Self::RATIO.0 as usize].domain = ParamDomain::Float {
            min: 1.0,
            max: 20.0,
        };
        // Keep the shared sidechain IDs stable; Duck is not an expander control.
        std::array::from_fn(|i| specs[i + usize::from(i >= Gate::DUCK.0 as usize)])
    }

    pub fn prepare(
        channels: usize,
        id: ProcessorId,
        settings: ExpanderSettings,
    ) -> Result<(Self, Vec<ParamSpec>), ProcessorError> {
        if !(1..=super::MAX_CHANNELS).contains(&channels) {
            return Err(ProcessorError::InvalidIo);
        }
        let specs = Self::parameters(id, settings);
        if !crate::control::specs_accept_initials(&specs) {
            return Err(ProcessorError::InvalidParameterDomain);
        }
        Ok((Self::new(channels), specs.to_vec()))
    }

    pub(crate) fn with_signals(channels: usize, publishers: DynamicsPublishers) -> Self {
        Self(Gate::with_signals(channels, publishers))
    }

    pub(crate) fn resolve_settings(
        settings: ExpanderSettings,
        mut intent: impl FnMut(ParameterId, ParamValue) -> ParamValue,
    ) -> ExpanderSettings {
        let g = Gate::resolve_settings(settings.gate(), |id, fallback| {
            if id == Gate::DUCK {
                fallback
            } else {
                intent(id, fallback)
            }
        });
        ExpanderSettings {
            threshold_db: g.threshold_db,
            attack_ms: g.attack_ms,
            release_ms: g.release_ms,
            hold_ms: g.hold_ms,
            range_db: g.range_db,
            ratio: g.ratio,
            knee_db: g.knee_db,
            sidechain: g.sidechain,
        }
    }
}

impl<S: ProcessingSample> RtProcessor<S> for Expander {
    fn signal_bindings(&self) -> &[ErasedBinding] {
        RtProcessor::<S>::signal_bindings(&self.0)
    }
    fn validate_io(&self, io: &PreparedIo) -> Result<(), ProcessorError> {
        RtProcessor::<S>::validate_io(&self.0, io)
    }
    fn supports_dynamic_sidechain_io(&self) -> bool {
        true
    }
    fn validate_parameters(&self, params: ProcessParameters<'_>) -> Result<(), ProcessorError> {
        for spec in Self::parameters(ProcessorId(0), ExpanderSettings::default()) {
            match (params.domain(spec.key.parameter), spec.domain) {
                (None, _) => return Err(ProcessorError::MissingParameter),
                (
                    Some(ParamDomain::Float { min, max }),
                    ParamDomain::Float {
                        min: low,
                        max: high,
                    },
                ) if min >= low && min <= max && max <= high => (),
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
        signals: ProcessSignals<'_>,
    ) {
        self.0.process_dynamics(ctx, io, params, signals, true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn expander_curve_has_true_downward_slope_continuous_knee_and_finite_silence() {
        let curve =
            |level, ratio, knee| Expander::target_reduction(level, -40.0, ratio, knee, -24.0);
        assert_eq!(curve(-50.0, 2.0, 0.0), 10.0);
        assert_eq!(curve(-50.0, 3.0, 0.0), 20.0);
        assert_eq!(curve(-50.0, 20.0, 0.0), 24.0);
        assert_eq!(curve(-37.0, 2.0, 6.0), 0.0);
        assert_eq!(curve(-40.0, 2.0, 6.0), 0.75);
        assert_eq!(curve(-43.0, 2.0, 6.0), 3.0);
        assert_eq!(curve(f64::NEG_INFINITY, 1.0, 6.0), 0.0);
        assert_eq!(curve(f64::NEG_INFINITY, 2.0, 6.0), 24.0);
    }
    #[test]
    fn expander_schema_excludes_duck_and_limits_ratio() {
        let mut settings = ExpanderSettings::default();
        let specs = Expander::parameters(ProcessorId(0), settings);
        assert!(specs.iter().all(|s| s.key.parameter != Gate::DUCK));
        settings.ratio = 21.0;
        assert!(matches!(
            Expander::prepare(2, ProcessorId(0), settings),
            Err(ProcessorError::InvalidParameterDomain)
        ));
    }
}
