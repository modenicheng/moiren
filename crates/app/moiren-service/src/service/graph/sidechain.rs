//! The sidechain detector front end shared by the dynamics processors:
//! the parameter vocabulary, the typed edit value, and the mapping to each
//! kernel's named `SC_*` parameter ids (design 27, R-ar: one shared parameter
//! set, one edit channel for all dynamics processors).

use super::{GraphNodeState, NodeKind};
use moiren_core::protocol::{ParamValue, ParameterId};
use moiren_engine::processor::{
    Compressor, Ducker, Expander, Gate, Limiter, SidechainSettings, SidechainSource,
};

/// Which dynamics processor owns a sidechain parameter; parameter ids are
/// per processor, and the edit carries the owner because the real-time
/// intent mapping resolves ids without the graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DynamicsProcessor {
    Compressor,
    Gate,
    Expander,
    Ducker,
    Limiter,
}

impl DynamicsProcessor {
    pub const ALL: [Self; 5] = [
        Self::Compressor,
        Self::Gate,
        Self::Limiter,
        Self::Ducker,
        Self::Expander,
    ];

    /// The node kind that carries this processor's detector front end; the
    /// exact inverse of [`Self::of_kind`].
    pub fn kind(self) -> NodeKind {
        match self {
            Self::Compressor => NodeKind::Compressor,
            Self::Gate => NodeKind::Gate,
            Self::Expander => NodeKind::Expander,
            Self::Ducker => NodeKind::Ducker,
            Self::Limiter => NodeKind::Limiter,
        }
    }

    /// The processor whose detector front end a node kind carries, `None`
    /// for every other kind.
    pub fn of_kind(kind: NodeKind) -> Option<Self> {
        match kind {
            NodeKind::Compressor => Some(Self::Compressor),
            NodeKind::Gate => Some(Self::Gate),
            NodeKind::Expander => Some(Self::Expander),
            NodeKind::Ducker => Some(Self::Ducker),
            NodeKind::Limiter => Some(Self::Limiter),
            _ => None,
        }
    }

    /// The sidechain settings this processor owns on a node of `kind` whose
    /// candidate state is `entry`, `None` when `kind` is not this processor's
    /// kind (design 27): the Compressor keeps its copy on the dedicated
    /// `CompressorState`, the others live in `BuiltinState`, and every node
    /// state carries a `CompressorState` whether or not its node is a
    /// Compressor — hence the explicit kind. One read path for every surface
    /// that shows the request — the inspector, the dials, the card badge — so
    /// none of them re-derives it from the candidate graph's edges.
    pub fn sidechain_on(
        self,
        kind: NodeKind,
        entry: &GraphNodeState,
    ) -> Option<&SidechainSettings> {
        if Self::of_kind(kind) != Some(self) {
            return None;
        }
        entry.sidechain(kind)
    }
}

/// The detector front end parameters shared by all dynamics processors.
/// One vocabulary for all dynamics kernels; the resolved ids differ, and
/// [`SidechainParameter::id`] maps each onto the processor's own named
/// constants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SidechainParameter {
    Source,
    Audition,
    HpfEnabled,
    HpfFreq,
    LpfEnabled,
    LpfFreq,
    Link,
}

impl SidechainParameter {
    pub const ALL: [Self; 7] = [
        Self::Source,
        Self::Audition,
        Self::HpfEnabled,
        Self::HpfFreq,
        Self::LpfEnabled,
        Self::LpfFreq,
        Self::Link,
    ];

    /// Resolves to the processor's own `SC_*` constant. Match on named
    /// constants (`Compressor::SC_SOURCE`, `Gate::SC_SOURCE`, ...); never
    /// derive ids by offset arithmetic.
    pub fn id(self, processor: DynamicsProcessor) -> ParameterId {
        match (processor, self) {
            (DynamicsProcessor::Compressor, Self::Source) => Compressor::SC_SOURCE,
            (DynamicsProcessor::Compressor, Self::Audition) => Compressor::SC_AUDITION,
            (DynamicsProcessor::Compressor, Self::HpfEnabled) => Compressor::SC_HPF_ENABLED,
            (DynamicsProcessor::Compressor, Self::HpfFreq) => Compressor::SC_HPF_FREQ,
            (DynamicsProcessor::Compressor, Self::LpfEnabled) => Compressor::SC_LPF_ENABLED,
            (DynamicsProcessor::Compressor, Self::LpfFreq) => Compressor::SC_LPF_FREQ,
            (DynamicsProcessor::Compressor, Self::Link) => Compressor::SC_LINK,
            (DynamicsProcessor::Gate, Self::Source) => Gate::SC_SOURCE,
            (DynamicsProcessor::Gate, Self::Audition) => Gate::SC_AUDITION,
            (DynamicsProcessor::Gate, Self::HpfEnabled) => Gate::SC_HPF_ENABLED,
            (DynamicsProcessor::Gate, Self::HpfFreq) => Gate::SC_HPF_FREQ,
            (DynamicsProcessor::Gate, Self::LpfEnabled) => Gate::SC_LPF_ENABLED,
            (DynamicsProcessor::Gate, Self::LpfFreq) => Gate::SC_LPF_FREQ,
            (DynamicsProcessor::Gate, Self::Link) => Gate::SC_LINK,
            (DynamicsProcessor::Expander, Self::Source) => Expander::SC_SOURCE,
            (DynamicsProcessor::Expander, Self::Audition) => Expander::SC_AUDITION,
            (DynamicsProcessor::Expander, Self::HpfEnabled) => Expander::SC_HPF_ENABLED,
            (DynamicsProcessor::Expander, Self::HpfFreq) => Expander::SC_HPF_FREQ,
            (DynamicsProcessor::Expander, Self::LpfEnabled) => Expander::SC_LPF_ENABLED,
            (DynamicsProcessor::Expander, Self::LpfFreq) => Expander::SC_LPF_FREQ,
            (DynamicsProcessor::Expander, Self::Link) => Expander::SC_LINK,
            (DynamicsProcessor::Ducker, Self::Source) => Ducker::SC_SOURCE,
            (DynamicsProcessor::Ducker, Self::Audition) => Ducker::SC_AUDITION,
            (DynamicsProcessor::Ducker, Self::HpfEnabled) => Ducker::SC_HPF_ENABLED,
            (DynamicsProcessor::Ducker, Self::HpfFreq) => Ducker::SC_HPF_FREQ,
            (DynamicsProcessor::Ducker, Self::LpfEnabled) => Ducker::SC_LPF_ENABLED,
            (DynamicsProcessor::Ducker, Self::LpfFreq) => Ducker::SC_LPF_FREQ,
            (DynamicsProcessor::Ducker, Self::Link) => Ducker::SC_LINK,
            (DynamicsProcessor::Limiter, Self::Source) => Limiter::SC_SOURCE,
            (DynamicsProcessor::Limiter, Self::Audition) => Limiter::SC_AUDITION,
            (DynamicsProcessor::Limiter, Self::HpfEnabled) => Limiter::SC_HPF_ENABLED,
            (DynamicsProcessor::Limiter, Self::HpfFreq) => Limiter::SC_HPF_FREQ,
            (DynamicsProcessor::Limiter, Self::LpfEnabled) => Limiter::SC_LPF_ENABLED,
            (DynamicsProcessor::Limiter, Self::LpfFreq) => Limiter::SC_LPF_FREQ,
            (DynamicsProcessor::Limiter, Self::Link) => Limiter::SC_LINK,
        }
    }

    /// The current settings value in the edit channel's own encoding: the
    /// source as its documented 0 = Auto, 1 = Internal, 2 = External integer.
    pub fn get(self, settings: &SidechainSettings) -> BuiltinValue {
        match self {
            Self::Source => BuiltinValue::Int(match settings.source {
                SidechainSource::Auto => 0,
                SidechainSource::Internal => 1,
                SidechainSource::External => 2,
            }),
            Self::Audition => BuiltinValue::Bool(settings.audition),
            Self::HpfEnabled => BuiltinValue::Bool(settings.hpf_enabled),
            Self::HpfFreq => BuiltinValue::Float(settings.hpf_freq_hz),
            Self::LpfEnabled => BuiltinValue::Bool(settings.lpf_enabled),
            Self::LpfFreq => BuiltinValue::Float(settings.lpf_freq_hz),
            Self::Link => BuiltinValue::Float(settings.stereo_link),
        }
    }

    /// Writes the value into the settings. `Err` says why the value does not
    /// fit this parameter — its kind, or an `Int` outside the source domain
    /// — and the settings stay unchanged (R-as: types are the contract, no
    /// coercion and no silent fallback to Auto).
    pub fn set(
        self,
        settings: &mut SidechainSettings,
        value: BuiltinValue,
    ) -> Result<(), SidechainValueError> {
        match (self, value) {
            (Self::Source, BuiltinValue::Int(source @ 0..=2)) => {
                settings.source = match source {
                    1 => SidechainSource::Internal,
                    2 => SidechainSource::External,
                    _ => SidechainSource::Auto,
                };
                Ok(())
            }
            (Self::Audition, BuiltinValue::Bool(audition)) => {
                settings.audition = audition;
                Ok(())
            }
            (Self::HpfEnabled, BuiltinValue::Bool(enabled)) => {
                settings.hpf_enabled = enabled;
                Ok(())
            }
            (Self::HpfFreq, BuiltinValue::Float(hz)) => {
                settings.hpf_freq_hz = hz;
                Ok(())
            }
            (Self::LpfEnabled, BuiltinValue::Bool(enabled)) => {
                settings.lpf_enabled = enabled;
                Ok(())
            }
            (Self::LpfFreq, BuiltinValue::Float(hz)) => {
                settings.lpf_freq_hz = hz;
                Ok(())
            }
            (Self::Link, BuiltinValue::Float(link)) => {
                settings.stereo_link = link;
                Ok(())
            }
            (Self::Source, BuiltinValue::Int(_)) => Err(SidechainValueError::SourceOutOfRange),
            _ => Err(SidechainValueError::KindMismatch),
        }
    }
}

/// Why a sidechain edit's value does not fit its parameter (design 27,
/// R-as). The edit reports each cause with its own message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidechainValueError {
    /// The value's kind (Float / Bool / Int) is not the parameter's kind.
    KindMismatch,
    /// The detector source index is outside 0..=2.
    SourceOutOfRange,
}

/// A value on the mixed-kind builtin edit channels (design 27, R-an: the
/// native-typed edits `SetMono`/`SetSwap` carry plain `bool`, and the
/// sidechain parameters mix floats, switches and one integer choice, so the
/// channel carries the kind instead of coercing everything through `f64`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BuiltinValue {
    Float(f64),
    Bool(bool),
    Int(i64),
}

impl BuiltinValue {
    /// `Float`/`Bool`/`Int` map onto the like-named `ParamValue` variants.
    pub fn param_value(self) -> ParamValue {
        match self {
            Self::Float(value) => ParamValue::Float(value),
            Self::Bool(value) => ParamValue::Bool(value),
            Self::Int(value) => ParamValue::Int(value),
        }
    }
}
