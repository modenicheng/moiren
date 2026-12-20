//! Inspector dials: one selected target, shared drag slots and one inline editor.
use super::*;
use crate::service::{
    AppRequest, BuiltinParameter, BuiltinValue, CompressorParameter, CompressorState,
    DynamicsProcessor, GraphEdit, GraphSnapshot, InputSelection, SidechainParameter,
};
use crate::ui::editors::{
    EditSurface, EditableValueFamily, PAN_STEP, SliderEdit, SliderSlot, balance_text,
    commit_closure, fold_minus, gain_db_text, parse_pan, start_value_edit, sync_slider_range,
};
use crate::ui::pages::graph::graph_canvas::KnobControl;
use crate::ui::presentation::db_text;
use crate::ui::widgets::{fader::SliderBehavior, rotary::rotary};
use controls::editable_value;
use moiren_core::graph::{EdgeId, NodeId, NodeKind, SendParams};
use moiren_core::protocol::ProcessorId;
use moiren_engine::{
    control::ParamDomain,
    processor::{
        Delay, DelaySettings, Ducker, DuckerSettings, Eq, EqBand, EqSettings, Expander,
        ExpanderSettings, Gate, GateSettings, Limiter, LimiterSettings,
    },
};
use moiren_i18n::t;
use std::collections::BTreeMap;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Dial {
    Balance(NodeId),
    Gain(NodeId),
    Pan(NodeId),
    Tone(NodeId),
    Compressor(NodeId, CompressorParameter),
    Builtin(NodeId, BuiltinParameter),
    DuckerSidechain(NodeId, DuckerSidechainDial),
    SendGain(EdgeId),
    SendPan(EdgeId),
}

/// Only the three continuous sidechain parameters can be edited as dials.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum DuckerSidechainDial {
    HighPass,
    LowPass,
    Link,
}
impl DuckerSidechainDial {
    pub(crate) const ALL: [Self; 3] = [Self::HighPass, Self::LowPass, Self::Link];
    fn parameter(self) -> SidechainParameter {
        match self {
            Self::HighPass => SidechainParameter::HpfFreq,
            Self::LowPass => SidechainParameter::LpfFreq,
            Self::Link => SidechainParameter::Link,
        }
    }
}

pub(crate) const EXPANDER_DIALS: [BuiltinParameter; 7] = [
    BuiltinParameter::ExpanderThreshold,
    BuiltinParameter::ExpanderRatio,
    BuiltinParameter::ExpanderKnee,
    BuiltinParameter::ExpanderAttack,
    BuiltinParameter::ExpanderHold,
    BuiltinParameter::ExpanderRelease,
    BuiltinParameter::ExpanderRange,
];

pub(crate) const DUCKER_DIALS: [BuiltinParameter; 5] = [
    BuiltinParameter::DuckerThreshold,
    BuiltinParameter::DuckerDepth,
    BuiltinParameter::DuckerAttack,
    BuiltinParameter::DuckerHold,
    BuiltinParameter::DuckerRelease,
];

#[derive(Clone, Copy)]
enum Units {
    Db,
    Gain,
    Hz,
    Ms,
    Ratio,
    Percent,
    Pan,
    Plain,
}

/// One wheel notch on a dial: a share of its own 0..1 sweep, or the physical
/// step the graph card's knob applies to the same parameter.
#[derive(Clone, Copy)]
enum WheelStep {
    /// A share of this dial's own sweep. Dials the card does not paint (send
    /// gain, feedback, EQ, the time constants) keep the generic hundredth.
    Sweep(f64),
    /// The card knob's native step (dB, ms, semitone, the shared
    /// [`PAN_STEP`]), read from [`KnobControl::spec`] so the card and the
    /// dial cannot drift apart.
    Card(KnobControl),
}

#[derive(Clone, Copy)]
struct Domain {
    min: f64,
    max: f64,
    default: f64,
    curved: bool,
    units: Units,
    /// One wheel notch: either this dial's own fraction of the 0..1 sweep or
    /// the physical step of the card knob for the same parameter. Nothing
    /// derives it from `units`.
    step: WheelStep,
}

impl Domain {
    fn new(min: f64, max: f64, default: f64, curved: bool, units: Units, step: f64) -> Self {
        Self {
            min,
            max,
            default: default.clamp(min, max),
            curved,
            units,
            step: WheelStep::Sweep(step),
        }
    }

    /// This dial edits the same parameter as `control`'s card knob: its wheel
    /// reads that knob's physical step in the dial's own units, then clamps to
    /// the dial's range. The ranges may differ (a node gain keeps its −72 dB
    /// floor while the card's gain knob stops at −60 dB), which is why the
    /// card's own clamp is not reused.
    fn card(self, control: KnobControl) -> Self {
        Self {
            step: WheelStep::Card(control),
            ..self
        }
    }

    /// The −1..=1 stereo-position domain (node balance and pan, send pan).
    /// One notch is [`PAN_STEP`] of the position, which is half that as a
    /// share of the −1..=1 → 0..1 sweep; the halving is exact, so eighty
    /// notches add up to the full span without residual.
    fn stereo() -> Self {
        let (min, max) = (-1., 1.);
        Self::new(min, max, 0., false, Units::Pan, PAN_STEP / (max - min))
    }

    fn position(self, value: f64) -> f32 {
        let span = self.max - self.min;
        if span == 0. {
            return 0.;
        }
        let offset = value.clamp(self.min, self.max) - self.min;
        (if self.curved {
            offset.ln_1p() / span.ln_1p()
        } else {
            offset / span
        }) as f32
    }

    fn value(self, position: f32) -> f64 {
        let span = self.max - self.min;
        let position = f64::from(position.clamp(0., 1.));
        let offset = if self.curved {
            (position * span.ln_1p()).exp_m1()
        } else {
            position * span
        };
        (self.min + offset).clamp(self.min, self.max)
    }

    /// Apply `notches` wheel notches to a 0..1 sweep position. A dial with a
    /// card counterpart steps in the parameter's working units through
    /// [`KnobControl::wheel_step`] and clamps to this dial's own range; every
    /// other dial steps by its declared share of the sweep. A touchpad pan
    /// bypasses this and tracks the fingers, so only the wheel changes.
    fn wheel(self, position: f32, notches: f32) -> f32 {
        match self.step {
            WheelStep::Sweep(share) => (position + notches * share as f32).clamp(0., 1.),
            WheelStep::Card(control) => {
                let stepped = control.wheel_step(self.value(position), f64::from(notches));
                self.position(stepped.clamp(self.min, self.max))
            }
        }
    }

    fn readout(self, value: f64) -> String {
        match self.units {
            Units::Db => format!("{value:.1} dB"),
            Units::Gain => db_text(gain_from_db(value)),
            Units::Hz => format!("{value:.1} Hz"),
            Units::Ms => format!("{value:.1} ms"),
            Units::Ratio => format!("{value:.2}:1"),
            Units::Percent => format!("{:.1}%", value * 100.),
            Units::Pan => balance_text(value),
            Units::Plain => format!("{value:.2}"),
        }
    }

    fn parse(self, text: &str, unlimited_gain: bool) -> Option<f64> {
        let text = fold_minus(text.trim());
        if matches!(self.units, Units::Pan) {
            return parse_pan(&text);
        }
        let suffix = match self.units {
            Units::Db | Units::Gain => "dB",
            Units::Hz => "Hz",
            Units::Ms => "ms",
            Units::Ratio => ":1",
            Units::Percent => "%",
            _ => "",
        };
        let stripped = text.strip_suffix(suffix).unwrap_or(&text).trim_end();
        if matches!(self.units, Units::Gain)
            && (stripped.eq_ignore_ascii_case("-inf") || stripped == "-∞")
        {
            return Some(f64::NEG_INFINITY);
        }
        let mut value = stripped.parse::<f64>().ok()?;
        if matches!(self.units, Units::Percent) && text.ends_with('%') {
            value /= 100.;
        }
        let valid = if unlimited_gain {
            10f64.powf(value / 20.).is_finite()
        } else {
            (self.min..=self.max).contains(&value)
        };
        (value.is_finite() && valid).then_some(value)
    }
}

fn gain_from_db(db: f64) -> f64 {
    if db == f64::NEG_INFINITY {
        0.
    } else {
        10f64.powf(db / 20.)
    }
}
fn gain_to_db(gain: f64) -> f64 {
    20. * gain.log10()
}

impl Dial {
    fn key(self) -> String {
        use BuiltinParameter::*;
        match self {
            Self::Balance(id) => format!("inspector-balance-{id:?}"),
            Self::Gain(id) => format!("inspector-node-gain-{id:?}"),
            Self::Pan(id) => format!("inspector-node-pan-{id:?}"),
            Self::Tone(_) => "tone-frequency".into(),
            Self::Compressor(_, parameter) => format!("compressor-{}", parameter.id().0),
            Self::SendGain(_) => "route-gain".into(),
            Self::SendPan(_) => "route-balance".into(),
            Self::Builtin(_, EqFrequency(id) | EqGain(id) | EqQ(id)) => {
                let key = match self {
                    Self::Builtin(_, EqFrequency(_)) => "eq-frequency",
                    Self::Builtin(_, EqGain(_)) => "eq-gain",
                    _ => "eq-q",
                };
                if id == 0 {
                    key.into()
                } else {
                    format!("{key}-{id}")
                }
            }
            Self::DuckerSidechain(_, dial) => match dial {
                DuckerSidechainDial::HighPass => "ducker-hpf-freq",
                DuckerSidechainDial::LowPass => "ducker-lpf-freq",
                DuckerSidechainDial::Link => "ducker-link",
            }
            .into(),
            Self::Builtin(_, parameter) => match parameter {
                DuckerThreshold => "ducker-threshold",
                DuckerDepth => "ducker-depth",
                DuckerAttack => "ducker-attack",
                DuckerHold => "ducker-hold",
                DuckerRelease => "ducker-release",
                DuckerHysteresis => "ducker-hysteresis",
                DelayTime => "delay-time",
                DelayFeedback => "delay-feedback",
                DelayMix => "delay-mix",
                EqFrequency(_) | EqGain(_) | EqQ(_) => unreachable!("handled above"),
                ExpanderThreshold => "expander-threshold",
                GateThreshold => "gate-threshold",
                ExpanderAttack => "expander-attack",
                GateAttack => "gate-attack",
                ExpanderRelease => "expander-release",
                GateRelease => "gate-release",
                ExpanderHold => "expander-hold",
                GateHold => "gate-hold",
                ExpanderRange => "expander-range",
                GateRange => "gate-range",
                ExpanderRatio => "expander-ratio",
                GateRatio => "gate-ratio",
                ExpanderKnee => "expander-knee",
                GateKnee => "gate-knee",
                LimiterThreshold => "limiter-threshold",
                LimiterRelease => "limiter-release",
                LimiterInputGain => "limiter-input-gain",
            }
            .into(),
        }
    }

    fn label(self) -> std::borrow::Cow<'static, str> {
        use BuiltinParameter::*;
        match self {
            Self::Balance(_) | Self::Pan(_) => t!("Balance"),
            Self::Gain(_) | Self::Builtin(_, EqGain(_)) => t!("Gain"),
            Self::Tone(_) | Self::Builtin(_, EqFrequency(_)) => t!("Frequency"),
            Self::Compressor(_, parameter) => t!(parameter.label()),
            Self::SendGain(_) => t!("Route gain"),
            Self::SendPan(_) => t!("Route balance"),
            Self::DuckerSidechain(_, dial) => match dial {
                DuckerSidechainDial::HighPass => t!("High-pass"),
                DuckerSidechainDial::LowPass => t!("Low-pass"),
                DuckerSidechainDial::Link => t!("Stereo link"),
            },
            Self::Builtin(_, parameter) => match parameter {
                DuckerDepth => t!("Depth"),
                DuckerHysteresis => t!("Hysteresis"),
                EqQ(_) => t!("Q"),
                DelayTime => t!("Time"),
                DelayFeedback => t!("Feedback"),
                DelayMix => t!("Wet mix"),
                DuckerThreshold | ExpanderThreshold | GateThreshold | LimiterThreshold => {
                    t!("Threshold")
                }
                DuckerAttack | ExpanderAttack | GateAttack => t!("Attack"),
                DuckerRelease | ExpanderRelease | GateRelease | LimiterRelease => t!("Release"),
                DuckerHold | ExpanderHold | GateHold => t!("Hold"),
                ExpanderRange | GateRange => t!("Range"),
                ExpanderRatio | GateRatio => t!("Ratio"),
                ExpanderKnee | GateKnee => t!("Knee"),
                LimiterInputGain => t!("Input gain"),
                EqFrequency(_) | EqGain(_) => unreachable!("handled above"),
            },
        }
    }

    fn read(self, graph: &GraphSnapshot) -> Option<(Domain, f64)> {
        use BuiltinParameter::*;
        use Units::*;
        // The step declaration: a parameter the graph card also paints reads
        // the card knob's physical step ([`Domain::card`]); a stereo position
        // declares the shared [`PAN_STEP`] on its sweep; every other dial the
        // generic hundredth. Nothing is derived from `units`.
        let step = 0.01;
        let pan = Domain::stereo();
        let gain = Domain::new(-72., 24., 0., false, Gain, step);
        let (domain, value) = match self {
            Self::Balance(id) => (pan, graph.node(id)?.mixer.balance),
            Self::Gain(id) => (
                gain.card(KnobControl::GainLevel),
                gain_to_db(graph.node(id)?.gain),
            ),
            Self::Pan(id) => (pan, graph.node(id)?.pan),
            Self::Tone(id) => {
                let Some(InputSelection::Tone { frequency_hz }) = graph.node(id)?.source else {
                    return None;
                };
                (
                    Domain::new(1., 23_999., 440., true, Hz, step).card(KnobControl::ToneFrequency),
                    frequency_hz,
                )
            }
            Self::Compressor(id, parameter) => {
                use CompressorParameter::*;
                let (min, max) = parameter.range();
                let (units, curved) = match parameter {
                    Attack | Release | Hold => (Ms, true),
                    Ratio => (Units::Ratio, true),
                    Mix => (Percent, false),
                    _ => (Db, false),
                };
                let domain = Domain::new(
                    min,
                    max,
                    CompressorState::default().value(parameter),
                    curved,
                    units,
                    step,
                );
                // The card paints a threshold and a ratio knob; those two
                // dials share the card's physical step. The time constants
                // and mix have no card counterpart and keep the sweep step.
                let domain = match parameter {
                    CompressorParameter::Threshold => domain.card(KnobControl::CompressorThreshold),
                    CompressorParameter::Ratio => domain.card(KnobControl::CompressorRatio),
                    _ => domain,
                };
                (domain, graph.node(id)?.compressor.value(parameter))
            }
            Self::DuckerSidechain(id, dial) => {
                let settings = graph.node(id)?.builtin.ducker()?;
                let default = DuckerSettings::default();
                let param = dial.parameter();
                let spec = Ducker::parameters(ProcessorId(0), default)
                    .into_iter()
                    .find(|spec| spec.key.parameter == param.id(DynamicsProcessor::Ducker))?;
                let ParamDomain::Float { min, max } = spec.domain else {
                    return None;
                };
                let BuiltinValue::Float(value) = param.get(&settings.sidechain) else {
                    return None;
                };
                let BuiltinValue::Float(initial) = param.get(&default.sidechain) else {
                    return None;
                };
                let frequency = dial != DuckerSidechainDial::Link;
                (
                    Domain::new(
                        min,
                        max,
                        initial,
                        frequency,
                        if frequency { Hz } else { Percent },
                        step,
                    ),
                    value,
                )
            }
            Self::Builtin(id, parameter) => {
                let state = &graph.node(id)?.builtin;
                let processor = ProcessorId(0);
                let (spec, default, value, units, curved) = match parameter {
                    EqFrequency(band_id) | EqGain(band_id) | EqQ(band_id) => {
                        let settings = state.eq()?;
                        let band = settings.bands.iter().find(|band| band.id == band_id)?;
                        let default = EqBand::default();
                        let spec = Eq::parameters(processor, settings)
                            .into_iter()
                            .find(|spec| spec.key.parameter == parameter.id())?;
                        match parameter {
                            EqFrequency(_) => {
                                (spec, default.frequency_hz, band.frequency_hz, Hz, true)
                            }
                            EqGain(_) => (spec, default.gain_db, band.gain_db, Db, false),
                            _ => (spec, default.q, band.q, Plain, true),
                        }
                    }
                    DelayTime | DelayFeedback | DelayMix => {
                        let s = state.delay()?;
                        let d = DelaySettings::default();
                        let params = Delay::parameters(processor, *s);
                        match parameter {
                            DelayTime => (params[0], d.delay_ms, s.delay_ms, Ms, true),
                            DelayFeedback => (params[1], d.feedback, s.feedback, Percent, false),
                            _ => (params[2], d.mix, s.mix, Percent, false),
                        }
                    }
                    DuckerThreshold | DuckerDepth | DuckerAttack | DuckerHold | DuckerRelease
                    | DuckerHysteresis => {
                        let s = state.ducker()?;
                        let d = DuckerSettings::default();
                        let spec = Ducker::parameters(processor, d)
                            .into_iter()
                            .find(|spec| spec.key.parameter == parameter.id())?;
                        match parameter {
                            DuckerThreshold => (spec, d.threshold_db, s.threshold_db, Db, false),
                            DuckerDepth => (spec, d.depth_db, s.depth_db, Db, false),
                            DuckerAttack => (spec, d.attack_ms, s.attack_ms, Ms, true),
                            DuckerHold => (spec, d.hold_ms, s.hold_ms, Ms, true),
                            DuckerRelease => (spec, d.release_ms, s.release_ms, Ms, true),
                            _ => (spec, d.hysteresis_db, s.hysteresis_db, Db, false),
                        }
                    }
                    ExpanderThreshold | ExpanderAttack | ExpanderRelease | ExpanderHold
                    | ExpanderRange | ExpanderRatio | ExpanderKnee => {
                        let s = state.expander()?;
                        let d = ExpanderSettings::default();
                        let spec = Expander::parameters(processor, d)
                            .into_iter()
                            .find(|spec| spec.key.parameter == parameter.id())?;
                        match parameter {
                            ExpanderThreshold => (spec, d.threshold_db, s.threshold_db, Db, false),
                            ExpanderAttack => (spec, d.attack_ms, s.attack_ms, Ms, true),
                            ExpanderRelease => (spec, d.release_ms, s.release_ms, Ms, true),
                            ExpanderHold => (spec, d.hold_ms, s.hold_ms, Ms, true),
                            ExpanderRange => (spec, d.range_db, s.range_db, Db, false),
                            ExpanderRatio => (spec, d.ratio, s.ratio, Ratio, true),
                            _ => (spec, d.knee_db, s.knee_db, Db, false),
                        }
                    }
                    GateThreshold | GateAttack | GateRelease | GateHold | GateRange => {
                        let s = state.gate()?;
                        let d = GateSettings::default();
                        let params = Gate::parameters(processor, *s);
                        match parameter {
                            GateThreshold => (params[0], d.threshold_db, s.threshold_db, Db, false),
                            GateAttack => (params[1], d.attack_ms, s.attack_ms, Ms, true),
                            GateRelease => (params[2], d.release_ms, s.release_ms, Ms, true),
                            GateHold => (params[3], d.hold_ms, s.hold_ms, Ms, true),
                            _ => (params[4], d.range_db, s.range_db, Db, false),
                        }
                    }
                    GateRatio | GateKnee => {
                        let s = state.gate()?;
                        let d = GateSettings::default();
                        // The expander parameters joined the table after the
                        // five originals, so the spec is found by id rather
                        // than by position; only the spec's initial tracks
                        // the settings, the domain is fixed.
                        let spec = Gate::parameters(processor, GateSettings::default())
                            .into_iter()
                            .find(|spec| spec.key.parameter == parameter.id())?;
                        match parameter {
                            GateRatio => (spec, d.ratio, s.ratio, Ratio, true),
                            _ => (spec, d.knee_db, s.knee_db, Db, false),
                        }
                    }
                    LimiterThreshold | LimiterRelease | LimiterInputGain => {
                        let s = state.limiter()?;
                        let d = LimiterSettings::default();
                        let params = Limiter::parameters(processor, *s);
                        match parameter {
                            LimiterThreshold => {
                                (params[0], d.threshold_db, s.threshold_db, Db, false)
                            }
                            LimiterRelease => (params[1], d.release_ms, s.release_ms, Ms, true),
                            _ => (params[2], d.input_gain_db, s.input_gain_db, Db, false),
                        }
                    }
                };
                let ParamDomain::Float { min, max } = spec.domain else {
                    return None;
                };
                let domain = Domain::new(min, max, default, curved, units, step);
                // The card's knobs for these parameters own their physical
                // step; the inspector dial reads it instead of declaring a
                // second, sweep-relative amount.
                let domain = match parameter {
                    BuiltinParameter::DelayTime => domain.card(KnobControl::DelayTime),
                    BuiltinParameter::DelayMix => domain.card(KnobControl::DelayMix),
                    BuiltinParameter::DuckerThreshold => domain.card(KnobControl::DuckerThreshold),
                    BuiltinParameter::DuckerDepth => domain.card(KnobControl::DuckerDepth),
                    BuiltinParameter::ExpanderThreshold => {
                        domain.card(KnobControl::ExpanderThreshold)
                    }
                    BuiltinParameter::ExpanderRatio => domain.card(KnobControl::ExpanderRatio),
                    BuiltinParameter::GateThreshold => domain.card(KnobControl::GateThreshold),
                    BuiltinParameter::LimiterThreshold => {
                        domain.card(KnobControl::LimiterThreshold)
                    }
                    _ => domain,
                };
                (domain, value)
            }
            Self::SendGain(id) => (
                gain,
                gain_to_db(graph.graph.get_edge(id).ok()?.params().gain),
            ),
            Self::SendPan(id) => (pan, graph.graph.get_edge(id).ok()?.params().pan),
        };
        Some((domain, value))
    }

    fn request(self, graph: &GraphSnapshot, value: f64) -> Option<AppRequest> {
        let edit = match self {
            Self::Balance(id) => {
                let mut state = graph.node(id)?.mixer;
                state.balance = value;
                GraphEdit::SetMixer { node: id, state }
            }
            Self::Gain(node) => GraphEdit::SetGain {
                node,
                gain: gain_from_db(value),
            },
            Self::Pan(node) => GraphEdit::SetPan { node, pan: value },
            Self::Tone(node) => GraphEdit::BindSource {
                node,
                source: InputSelection::Tone {
                    frequency_hz: value,
                },
            },
            Self::Compressor(node, parameter) => GraphEdit::SetCompressor {
                node,
                parameter,
                value,
            },
            Self::DuckerSidechain(node, dial) => GraphEdit::SetSidechainParameter {
                node,
                processor: DynamicsProcessor::Ducker,
                parameter: dial.parameter(),
                value: BuiltinValue::Float(value),
            },
            Self::Builtin(node, parameter) => GraphEdit::SetBuiltinParameter {
                node,
                parameter,
                value,
            },
            Self::SendGain(edge) | Self::SendPan(edge) => {
                let mut params: SendParams = *graph.graph.get_edge(edge).ok()?.params();
                match self {
                    Self::SendGain(_) => params.gain = gain_from_db(value),
                    _ => params.pan = value,
                }
                GraphEdit::SetSend { edge, params }
            }
        };
        Some(AppRequest::EditGraph(edit))
    }
}

#[derive(Clone, Copy)]
pub(crate) struct EqDrag {
    pub(crate) node: NodeId,
    pub(crate) band: u8,
    pub(crate) gain_adjustable: bool,
    pub(crate) frequency_hz: f64,
    pub(crate) gain_db: f64,
    pub(crate) last_pos: gpui_kit::Point<Pixels>,
}

#[derive(Clone, Copy)]
pub(crate) struct DynamicsDrag {
    pub(crate) node: NodeId,
    /// Threshold (dB) for all dynamics nodes.
    pub(crate) primary: f64,
    /// Ratio (Compressor/Gate/Expander) or Depth dB (Ducker); unused for Limiter.
    pub(crate) secondary: f64,
    pub(crate) last_pos: gpui_kit::Point<Pixels>,
}

pub(crate) struct InspectorDials {
    pub(crate) input: Entity<component::input::InputState>,
    pub(crate) editing: Option<Dial>,
    pub(crate) slots: BTreeMap<Dial, SliderSlot>,
    pub(crate) eq_selection: Option<(NodeId, u8)>,
    pub(crate) eq_drag: Option<EqDrag>,
    pub(crate) eq_hover: Option<(NodeId, gpui_kit::Point<Pixels>)>,
    pub(crate) eq_shape_menu: Option<NodeId>,
    pub(crate) eq_expanded: Option<NodeId>,
    pub(crate) dynamics_drag: Option<DynamicsDrag>,
}

impl InspectorDials {
    pub(crate) fn eq_band<'a>(&self, node: NodeId, settings: &'a EqSettings) -> Option<&'a EqBand> {
        self.eq_selection
            .filter(|(selected_node, _)| *selected_node == node)
            .and_then(|(_, id)| settings.bands.iter().find(|band| band.id == id))
            .or_else(|| settings.bands.first())
    }

    pub(crate) fn new(
        shell: gpui_kit::WeakEntity<StudioShell>,
        window: &mut Window,
        cx: &mut Context<crate::ui::inspector::InspectorView>,
    ) -> Self {
        let input = cx.new(|cx| component::input::InputState::new(window, cx));
        cx.subscribe(
            &input,
            move |inspector, _, event: &component::input::InputEvent, cx| {
                if matches!(
                    event,
                    component::input::InputEvent::PressEnter { .. }
                        | component::input::InputEvent::Blur
                ) && let Some(dial) = inspector.dials.editing.take()
                {
                    let text = inspector.dials.input.read(cx).value().to_string();
                    if let Some(shell) = shell.upgrade() {
                        shell.update(cx, |shell, cx| {
                            shell.apply_inspector_dial_text(dial, &text, cx);
                            cx.notify();
                        });
                    }
                }
            },
        )
        .detach();
        Self {
            input,
            editing: None,
            slots: BTreeMap::new(),
            eq_selection: None,
            eq_drag: None,
            eq_hover: None,
            eq_shape_menu: None,
            eq_expanded: None,
            dynamics_drag: None,
        }
    }
}

impl StudioShell {
    fn apply_inspector_dial_text(&mut self, dial: Dial, text: &str, cx: &mut App) {
        self.state.update(cx, |state, _| {
            let graph = &state.snapshot.graph;
            if let Some((domain, current)) = dial.read(graph)
                && let Some(value) = domain.parse(text, matches!(dial, Dial::SendGain(_)))
                && value != current
                && let Some(request) = dial.request(graph, value)
            {
                state.dispatch(request);
            }
        });
    }

    pub(crate) fn commit_inspector_dial(&mut self, cx: &mut App) -> bool {
        let Some((dial, input)) = self.inspector.update(cx, |inspector, _| {
            inspector
                .dials
                .editing
                .take()
                .map(|dial| (dial, inspector.dials.input.clone()))
        }) else {
            return false;
        };
        let text = input.read(cx).value().to_string();
        self.apply_inspector_dial_text(dial, &text, cx);
        true
    }

    pub(crate) fn sync_inspector_dials(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let snapshot = self.state.read(cx).snapshot.clone();
        let graph = &snapshot.graph;
        let mut dials = Vec::new();
        if self.chrome.inspector_open && !self.presentation.workspace.is_settings() {
            let page = self.presentation.page();
            if matches!(page, Page::Graph | Page::Mixer)
                && let Some(id) = self.selection.node
                && let Ok(node) = graph.graph.get_node(id)
            {
                if node.channels() == 2 {
                    dials.push(Dial::Balance(id));
                }
                use BuiltinParameter::*;
                let builtin: &[_] =
                    match node.kind() {
                        NodeKind::Source => {
                            dials.push(Dial::Tone(id));
                            &[]
                        }
                        NodeKind::Gain => {
                            dials.push(Dial::Gain(id));
                            &[]
                        }
                        NodeKind::Pan => {
                            dials.push(Dial::Pan(id));
                            &[]
                        }
                        NodeKind::Compressor => {
                            dials.extend(CompressorParameter::ALL.map(|p| Dial::Compressor(id, p)));
                            &[]
                        }
                        NodeKind::Eq => {
                            if let Some(band) = graph
                                .node(id)
                                .and_then(|entry| entry.builtin.eq())
                                .and_then(|settings| {
                                    self.inspector.read(cx).dials.eq_band(id, settings)
                                })
                            {
                                dials.extend(
                                    [EqFrequency(band.id), EqGain(band.id), EqQ(band.id)]
                                        .map(|parameter| Dial::Builtin(id, parameter)),
                                );
                            }
                            &[]
                        }
                        NodeKind::Delay => &[DelayTime, DelayFeedback, DelayMix],
                        NodeKind::Ducker => {
                            if self.inspector.read(cx).section_open(
                                crate::ui::inspector::InspectorSection::DuckerAdvanced,
                            ) {
                                dials.push(Dial::Builtin(id, DuckerHysteresis));
                                dials.extend(
                                    DuckerSidechainDial::ALL
                                        .map(|dial| Dial::DuckerSidechain(id, dial)),
                                );
                            }
                            &DUCKER_DIALS
                        }
                        NodeKind::Expander => &EXPANDER_DIALS,
                        NodeKind::Gate => &[
                            GateThreshold,
                            GateAttack,
                            GateRelease,
                            GateHold,
                            GateRange,
                            GateRatio,
                            GateKnee,
                        ],
                        NodeKind::Limiter => &[LimiterThreshold, LimiterRelease, LimiterInputGain],
                        _ => &[],
                    };
                dials.extend(builtin.iter().map(|p| Dial::Builtin(id, *p)));
            } else if matches!(page, Page::Graph | Page::Mixer | Page::Matrix)
                && let Some((src, dst)) = self.selection.route
                && let Some(edge) = graph
                    .graph
                    .edges()
                    .iter()
                    .find(|e| e.src_port() == src && e.dst_port() == dst)
            {
                dials.extend([Dial::SendGain(edge.id()), Dial::SendPan(edge.id())]);
            }
        }
        let rows: Vec<_> = dials
            .into_iter()
            .filter_map(|dial| {
                let (domain, current) = dial.read(graph)?;
                let edit = Box::new(move |position, graph: &GraphSnapshot| {
                    let (domain, _) = dial.read(graph)?;
                    let mut value = domain.value(position);
                    if position == 0. && matches!(domain.units, Units::Gain) {
                        value = f64::NEG_INFINITY;
                    }
                    dial.request(graph, value)
                }) as SliderEdit;
                Some((dial, domain.position(current), edit))
            })
            .collect();
        let state = self.state.clone();
        self.inspector.update(cx, |inspector, cx| {
            inspector.dials.slots.retain(|dial, slot| {
                let keep = rows.iter().any(|(key, _, _)| key == dial);
                if !keep {
                    slot.cancel_drag();
                }
                keep
            });
            if inspector
                .dials
                .editing
                .is_some_and(|key| !rows.iter().any(|(dial, _, _)| *dial == key))
            {
                inspector.dials.editing = None;
            }
            sync_slider_range(
                window,
                cx,
                &state,
                &mut inspector.dials.slots,
                rows,
                [0., 1., 0.001],
                |dial, dispatch, slider| {
                    let (domain, _) = dial.read(graph).expect("visible dial domain");
                    SliderBehavior {
                        step: std::rc::Rc::new(move |current, notches| {
                            domain.wheel(current, notches)
                        }),
                        reset: domain.position(domain.default),
                        commit: commit_closure(dispatch, &slider),
                    }
                },
            );
        });
    }
}

pub(crate) fn dial_control(dial: Dial, shell: &StudioShell, cx: &Context<StudioShell>) -> Div {
    let graph = &shell.state.read(cx).snapshot.graph;
    let Some(slot) = shell.inspector.read(cx).dials.slots.get(&dial) else {
        return div();
    };
    let (domain, published) = dial.read(graph).expect("visible dial value");
    let value = slot.leading_value(cx).map_or(published, |position| {
        if position == 0. && matches!(domain.units, Units::Gain) {
            f64::NEG_INFINITY
        } else {
            domain.value(position)
        }
    });
    let key = dial.key();
    let this = cx.entity();
    let legacy = match dial {
        Dial::Balance(id) => Some((id, EditableValueFamily::Balance)),
        Dial::Gain(id) => Some((id, EditableValueFamily::NodeGain)),
        Dial::Pan(id) => Some((id, EditableValueFamily::NodePan)),
        _ => None,
    };
    let readout = domain.readout(value);
    let label = if let Some((id, family)) = legacy {
        let (editing, input) = match family {
            EditableValueFamily::Balance => (
                shell
                    .mixer
                    .presentation
                    .balance_editor(EditSurface::Inspector),
                &shell.mixer.presentation.balance_inputs[&id],
            ),
            EditableValueFamily::NodeGain => (
                shell.mixer.presentation.editing_node_gain,
                &shell.mixer.presentation.node_gain_inputs[&id],
            ),
            EditableValueFamily::NodePan => (
                shell.mixer.presentation.editing_node_pan,
                &shell.mixer.presentation.node_pan_inputs[&id],
            ),
            EditableValueFamily::Fader => unreachable!(),
        };
        let label_key = if matches!(dial, Dial::Balance(_)) {
            format!("balance-label-{id:?}")
        } else {
            key.clone()
        };
        editable_value(
            label_key,
            readout,
            editing == Some(id),
            input,
            start_value_edit(this, EditSurface::Inspector, family, id, move |graph| {
                let (_, current) = dial.read(graph).expect("editing current dial");
                match family {
                    EditableValueFamily::Balance => balance_text(current),
                    EditableValueFamily::NodeGain => gain_db_text(gain_from_db(current)),
                    _ => current.to_string(),
                }
            }),
            px(theme::TEXT_CAPTION),
            TextAlign::Center,
        )
    } else {
        let inspector = shell.inspector.read(cx);
        editable_value(
            key.clone(),
            readout,
            inspector.dials.editing == Some(dial),
            &inspector.dials.input,
            move |_, window, cx| {
                let input = this.update(cx, |shell, cx| {
                    let (domain, value) = dial.read(&shell.state.read(cx).snapshot.graph)?;
                    let input = shell.inspector.update(cx, |inspector, _| {
                        inspector.dials.editing = Some(dial);
                        inspector.dials.input.clone()
                    });
                    let text = match domain.units {
                        Units::Gain if !value.is_finite() => "-inf".into(),
                        Units::Pan => value.to_string(),
                        _ => value.to_string(),
                    };
                    input.update(cx, |state, cx| {
                        state.set_value(text, window, cx);
                        state.select_all(window, cx);
                    });
                    cx.notify();
                    Some(input)
                });
                if let Some(input) = input {
                    window.focus(&input.read(cx).focus_handle(cx), cx);
                }
            },
            px(theme::TEXT_CAPTION),
            TextAlign::Center,
        )
    };
    let neutral = if domain.min < 0. && domain.max > 0. {
        domain.position(0.)
    } else {
        0.
    };
    div()
        .flex()
        .flex_col()
        .items_center()
        .flex_1()
        .min_w_0()
        .gap(px(theme::SPACE_0_5))
        .child(
            div()
                .text_size(px(theme::TEXT_CAPTION))
                .text_color(theme::TEXT_MUTED)
                .truncate()
                .max_w_full()
                .child(dial.label()),
        )
        .child(rotary(format!("{key}-dial"), slot, neutral, cx))
        .child(
            label
                .w_full()
                .max_w(px(88.))
                .font_family(theme::FONT_MONO)
                .text_color(theme::TEXT)
                .hover(|style| style.text_color(theme::controls::FOCUS))
                .gpui_test_observe(),
        )
}

pub(crate) fn dial_bank(shell: &StudioShell, rows: &[Dial], cx: &Context<StudioShell>) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_2))
        .children(rows.chunks(3).map(|row| {
            div()
                .flex()
                .gap(px(theme::SPACE_1))
                .children(row.iter().map(|dial| dial_control(*dial, shell, cx)))
        }))
}

#[cfg(test)]
mod tests {
    use super::{Dial, Domain, Units, WheelStep};
    use crate::service::{
        BuiltinParameter, BuiltinState, CompressorParameter, CompressorState, GraphNodeState,
        GraphSnapshot, InputSelection, MixerState,
    };
    use crate::ui::editors::PAN_STEP;
    use crate::ui::pages::graph::graph_canvas::KnobControl;
    use moiren_core::graph::{LogicalGraph, NodeId, NodeKind};
    use moiren_engine::processor::DelaySettings;

    #[test]
    fn rotary_mapping_preserves_zero_and_resolves_short_times() {
        let domain = Domain::new(0., 5000., 30., true, Units::Ms, 0.01);
        assert_eq!(domain.value(0.), 0.);
        assert_eq!(domain.value(1.), 5000.);
        assert!((domain.value(domain.position(2.)) - 2.).abs() < 0.0001);
        assert!(domain.position(2.) > 0.1);
    }

    #[test]
    fn dial_parser_accepts_units_but_rejects_invalid_values() {
        let time = Domain::new(0., 5000., 30., true, Units::Ms, 0.01);
        assert_eq!(time.parse("1.25 ms", false), Some(1.25));
        assert_eq!(time.parse("－2 ms", false), None);
        assert_eq!(time.parse("NaN", false), None);
        let pan = Domain::stereo();
        assert_eq!(pan.parse("R 25", false), Some(0.25));
        assert_eq!(pan.parse("101", false), None);
        let gain = Domain::new(-72., 24., 0., false, Units::Gain, 0.01);
        assert_eq!(gain.parse("-∞ dB", true), Some(f64::NEG_INFINITY));
        assert_eq!(gain.parse("30 dB", true), Some(30.));
        assert_eq!(gain.parse("1e20", true), None);
    }

    /// The Gate's expander dials carry their stable element ids and a
    /// catalogue label. The label goes through `t!`, so only its presence is
    /// asserted: the process-global locale is not pinned here.
    #[test]
    fn gate_ratio_and_knee_dials_carry_element_ids_and_labels() {
        use super::Dial;
        use crate::service::BuiltinParameter;
        let mut graph = moiren_core::graph::LogicalGraph::new();
        let id = graph
            .create_node(moiren_core::graph::NodeKind::Gate, 2)
            .expect("throwaway gate node");
        for (parameter, key) in [
            (BuiltinParameter::GateRatio, "gate-ratio"),
            (BuiltinParameter::GateKnee, "gate-knee"),
        ] {
            let dial = Dial::Builtin(id, parameter);
            assert_eq!(dial.key(), key);
            assert!(!dial.label().trim().is_empty(), "{} label", key);
        }
    }

    /// One wheel gesture through the same [`Domain::wheel`] the production
    /// behavior closure calls, then committed as a new sweep position.
    fn wheel(domain: Domain, current: f64, notches: f32) -> f64 {
        domain.value(domain.wheel(domain.position(current), notches))
    }

    #[test]
    fn a_pan_dial_steps_by_the_shared_stereo_step_and_uncarded_dials_by_their_sweep() {
        // Exactly the shared step: one notch off centre is R 2.5 (0.025), and
        // a notch back is C again — the stereo position dials (node balance,
        // node pan, send pan) all declare this one domain. The dial's domain
        // step is PAN_STEP as a share of the −1..=1 → 0..1 sweep.
        let pan = Domain::stereo();
        assert!(matches!(pan.step, WheelStep::Sweep(share) if share == PAN_STEP / 2.));
        assert!((wheel(pan, 0., 1.) - PAN_STEP).abs() < 1e-6);
        assert!((wheel(pan, 0., -1.) + PAN_STEP).abs() < 1e-6);
        assert!((wheel(pan, 0.5, 1.) - 0.525).abs() < 1e-6);
        assert!(wheel(pan, wheel(pan, 0., 1.), -1.).abs() < 1e-6);
        // Eighty notches cross the span and clamp at the rail (the dial's own
        // sweep is f32, so the rail is reached to f32 precision).
        let mut value = -1.;
        for _ in 0..80 {
            value = wheel(pan, value, 1.);
        }
        assert!((value - 1.).abs() < 1e-5, "80 notches ended at {value}");
        assert_eq!(wheel(pan, 1., 1.), 1.);
        assert_eq!(wheel(pan, -1., -1.), -1.);
        // A dial the card does not paint keeps its plain hundredth-of-the-
        // sweep step: a linear 0..1 mix moves 0.01 a notch and never picks up
        // the shared stereo step. (The card-shared dials are pinned against
        // the card itself in the cross-surface test below.)
        let mix = Domain::new(0., 1., 0.5, false, Units::Percent, 0.01);
        assert!(matches!(mix.step, WheelStep::Sweep(0.01)));
        assert!((wheel(mix, 0.5, 1.) - 0.51).abs() < 1e-6);
    }

    struct SharedIds {
        gain: NodeId,
        pan: NodeId,
        source: NodeId,
        compressor: NodeId,
        delay: NodeId,
        ducker: NodeId,
        expander: NodeId,
        gate: NodeId,
        limiter: NodeId,
    }

    /// The candidate snapshot a shared-parameter test needs: one node per kind
    /// the card and the inspector both paint, with the gain and the delay mix
    /// off their rails so a notch has room to move.
    fn shared_parameter_snapshot() -> (GraphSnapshot, SharedIds) {
        fn add(
            graph: &mut LogicalGraph,
            nodes: &mut Vec<GraphNodeState>,
            kind: NodeKind,
        ) -> NodeId {
            let id = graph.create_node(kind, 2).expect("test node");
            let mut state = GraphNodeState {
                id,
                label: "n".into(),
                gain: 1.,
                pan: 0.,
                mono: false,
                swap: false,
                mixer: MixerState::default(),
                compressor: CompressorState::default(),
                builtin: BuiltinState::for_kind(kind),
                source: None,
                output_endpoint_id: None,
                plugin: None,
                tint: None,
                media: None,
            };
            match kind {
                NodeKind::Gain => state.gain = 0.5,
                NodeKind::Source => {
                    state.source = Some(InputSelection::Tone { frequency_hz: 440. })
                }
                NodeKind::Delay => {
                    state.builtin = BuiltinState::Delay(DelaySettings {
                        mix: 0.5,
                        ..DelaySettings::default()
                    })
                }
                _ => {}
            }
            nodes.push(state);
            id
        }

        let mut graph = LogicalGraph::new();
        let mut nodes = Vec::new();
        let ids = SharedIds {
            gain: add(&mut graph, &mut nodes, NodeKind::Gain),
            pan: add(&mut graph, &mut nodes, NodeKind::Pan),
            source: add(&mut graph, &mut nodes, NodeKind::Source),
            compressor: add(&mut graph, &mut nodes, NodeKind::Compressor),
            delay: add(&mut graph, &mut nodes, NodeKind::Delay),
            ducker: add(&mut graph, &mut nodes, NodeKind::Ducker),
            expander: add(&mut graph, &mut nodes, NodeKind::Expander),
            gate: add(&mut graph, &mut nodes, NodeKind::Gate),
            limiter: add(&mut graph, &mut nodes, NodeKind::Limiter),
        };
        let snapshot = GraphSnapshot {
            exports: Vec::new(),
            graph,
            nodes,
            candidate_revision: 1,
            active_revision: None,
            pending_revision: None,
            last_error: None,
            faults: Vec::new(),
            can_undo: false,
            can_redo: false,
            preparing_nodes: Vec::new(),
            plugin_state_generation: 0,
            plugin_revisions: std::collections::BTreeMap::new(),
            recording: Vec::new(),
            media: Vec::new(),
        };
        (snapshot, ids)
    }

    /// One physical step per shared parameter, on both surfaces: the domain
    /// rows come from the real `Dial::read` builder, and the card's own
    /// `KnobControl::wheel` is the other side. The expected column pins the
    /// amount a notch actually is (1 dB, 10 ms, a semitone, 2.5 %), so this
    /// cannot pass by both surfaces agreeing on a wrong step.
    #[test]
    fn the_card_and_the_inspector_wheel_the_same_physical_step_for_shared_parameters() {
        let (snapshot, ids) = shared_parameter_snapshot();
        let gain_db = 20. * 0.5f64.log10();
        let cases: [(Dial, KnobControl, f64, f64); 14] = [
            (
                Dial::Gain(ids.gain),
                KnobControl::GainLevel,
                gain_db,
                gain_db + 1.,
            ),
            (Dial::Pan(ids.pan), KnobControl::PanPosition, 0., PAN_STEP),
            (
                Dial::Balance(ids.pan),
                KnobControl::PanPosition,
                0.,
                PAN_STEP,
            ),
            (
                Dial::Tone(ids.source),
                KnobControl::ToneFrequency,
                440.,
                440. * 2f64.powf(1. / 12.),
            ),
            (
                Dial::Compressor(ids.compressor, CompressorParameter::Threshold),
                KnobControl::CompressorThreshold,
                -18.,
                -17.,
            ),
            (
                Dial::Compressor(ids.compressor, CompressorParameter::Ratio),
                KnobControl::CompressorRatio,
                4.,
                4.4,
            ),
            (
                Dial::Builtin(ids.delay, BuiltinParameter::DelayTime),
                KnobControl::DelayTime,
                250.,
                260.,
            ),
            (
                Dial::Builtin(ids.delay, BuiltinParameter::DelayMix),
                KnobControl::DelayMix,
                0.5,
                0.525,
            ),
            (
                Dial::Builtin(ids.ducker, BuiltinParameter::DuckerThreshold),
                KnobControl::DuckerThreshold,
                -32.,
                -31.,
            ),
            (
                Dial::Builtin(ids.ducker, BuiltinParameter::DuckerDepth),
                KnobControl::DuckerDepth,
                12.,
                13.,
            ),
            (
                Dial::Builtin(ids.expander, BuiltinParameter::ExpanderThreshold),
                KnobControl::ExpanderThreshold,
                -40.,
                -39.,
            ),
            (
                Dial::Builtin(ids.expander, BuiltinParameter::ExpanderRatio),
                KnobControl::ExpanderRatio,
                2.,
                2.2,
            ),
            (
                Dial::Builtin(ids.gate, BuiltinParameter::GateThreshold),
                KnobControl::GateThreshold,
                -40.,
                -39.,
            ),
            (
                Dial::Builtin(ids.limiter, BuiltinParameter::LimiterThreshold),
                KnobControl::LimiterThreshold,
                -1.,
                0.,
            ),
        ];
        for (dial, control, current, expected) in cases {
            let key = dial.key();
            let (domain, published) = dial.read(&snapshot).expect("shared-parameter dial row");
            assert!(
                (published - current).abs() < 1e-9,
                "{}: expected the default {current}, read {published}",
                key
            );
            // The detent, its reverse and a fine-grained fraction all land on
            // the card's value: only the inspector's f32 sweep position
            // rounds, never the physical step.
            for notches in [1., -1., 0.25] {
                let by_dial = domain.value(domain.wheel(domain.position(published), notches));
                let by_card = control.wheel(published, f64::from(notches));
                assert!(
                    (by_dial - by_card).abs() < 1e-3,
                    "{key}: {notches} notch dials to {by_dial}, card to {by_card}"
                );
            }
            let stepped = domain.value(domain.wheel(domain.position(published), 1.));
            assert!(
                (stepped - expected).abs() < 1e-3,
                "{key}: one notch from {current} must land at {expected}, got {stepped}"
            );
        }
    }

    /// The rows the running shell actually builds follow the same
    /// declaration: a stereo position keeps the shared sweep step, and a Gain
    /// node's dial carries the card control, so its wheel comes from the card
    /// knob rather than a second sweep-relative amount. (The values themselves
    /// are compared off the rails in the pure cross-surface test: the rig's
    /// Gain node sits at digital zero, whose −∞ readout is a separate range
    /// question.)
    #[cfg(feature = "gpui-test")]
    #[gpui_kit::test]
    fn inspector_rows_carry_the_card_step_for_shared_parameters(cx: &mut gpui_kit::TestAppContext) {
        let runtime = crate::ui::shell::test_harness::test_shell(cx).2;
        let handle = runtime.handle();
        let snapshot = crate::ui::shell::test_harness::initial_projection(&handle);
        let graph: &GraphSnapshot = &snapshot.graph;
        let node = |kind| {
            graph
                .graph
                .nodes()
                .iter()
                .find(|node| node.kind() == kind)
                .expect("default rig node")
                .id()
        };
        let (fold, pan, gain) = (
            graph.nodes[1].id,
            node(moiren_core::graph::NodeKind::Pan),
            node(moiren_core::graph::NodeKind::Gain),
        );
        // A stereo position: 1/40 of the −1..=1 range is 1/80 of the sweep.
        for stereo in [Dial::Balance(fold), Dial::Pan(pan)] {
            let (domain, _) = stereo.read(graph).expect("stereo dial row");
            assert!(
                matches!(domain.step, WheelStep::Sweep(share)
                    if (share - PAN_STEP / 2.).abs() < 1e-12),
                "{} carries the stereo sweep step",
                match stereo {
                    Dial::Balance(_) => "the balance dial",
                    _ => "the pan dial",
                }
            );
        }
        let (domain, _) = Dial::Gain(gain).read(graph).expect("gain dial row");
        assert!(
            matches!(domain.step, WheelStep::Card(KnobControl::GainLevel)),
            "the gain dial reads the card knob's physical step"
        );
        crate::ui::shell::test_harness::finish_service(runtime);
    }
}
