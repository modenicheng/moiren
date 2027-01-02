//! Inspector dials: one selected target, shared drag slots and one inline editor.
use super::*;
use crate::service::{
    AppRequest, BuiltinParameter, BuiltinValue, CompressorParameter, DynamicsProcessor, GraphEdit,
    GraphSnapshot, InputSelection, SidechainParameter,
};
use crate::ui::editors::{
    EditSurface, EditableValueFamily, EntryOutcome, PAN_STEP, SliderEdit, SliderSlot,
    balance_entry_hint, balance_text, commit_closure, fold_minus, gain_db_text, gain_entry_hint,
    parse_pan, start_value_edit, sync_slider_range,
};
use crate::ui::pages::graph::graph_canvas::KnobControl;
use crate::ui::presentation::db_text;
use crate::ui::widgets::{fader::SliderBehavior, rotary::rotary};
use controls::{EditState, editable_value, entry_hint_line};
use moiren_core::graph::{EdgeId, NodeId, NodeKind, SendParams};
use moiren_core::protocol::ProcessorId;
use moiren_engine::{
    control::ParamDomain,
    processor::{Delay, DelaySettings, EqBand, EqSettings},
};
use moiren_i18n::t;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Dial {
    Balance(NodeId),
    Gain(NodeId),
    Pan(NodeId),
    Tone(NodeId),
    Compressor(NodeId, CompressorParameter),
    Builtin(NodeId, BuiltinParameter),
    /// One of the three continuous sidechain parameters on any dynamics
    /// processor (design 27, S3c-3): the processor names the owner because
    /// the edit resolves ids without the graph.
    Sidechain(NodeId, DynamicsProcessor, SidechainDial),
    SendGain(EdgeId),
    SendPan(EdgeId),
}

/// Only the three continuous sidechain parameters can be edited as dials;
/// the source choice, audition and filter switches are not dials.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum SidechainDial {
    HighPass,
    LowPass,
    Link,
}

impl SidechainDial {
    pub(crate) const ALL: [Self; 3] = [Self::HighPass, Self::LowPass, Self::Link];

    fn parameter(self) -> SidechainParameter {
        match self {
            Self::HighPass => SidechainParameter::HpfFreq,
            Self::LowPass => SidechainParameter::LpfFreq,
            Self::Link => SidechainParameter::Link,
        }
    }

    /// The element-id suffix of this dial, appended to the processor's
    /// [`sidechain_key_prefix`].
    fn key_suffix(self) -> &'static str {
        match self {
            Self::HighPass => "hpf-freq",
            Self::LowPass => "lpf-freq",
            Self::Link => "link",
        }
    }
}

/// The element-id prefix of a dynamics processor's sidechain controls: every
/// sidechain switch and dial id is `{prefix}-{part}`, so one inspector can
/// never address another processor's control.
pub(crate) fn sidechain_key_prefix(processor: DynamicsProcessor) -> &'static str {
    match processor {
        DynamicsProcessor::Compressor => "compressor",
        DynamicsProcessor::Gate => "gate",
        DynamicsProcessor::Expander => "expander",
        DynamicsProcessor::Ducker => "ducker",
        DynamicsProcessor::Limiter => "limiter",
    }
}

/// Which optional inspector groups are open: the dial sync reserves slots
/// for exactly the dials the open sections paint, so a closed group's dials
/// hold no editor and a reopened one finds its slots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct OpenDialGroups {
    /// The Ducker's Advanced section (hysteresis plus its sidechain dials).
    pub(crate) ducker_advanced: bool,
    /// The sidechain section of Compressor / Gate / Expander / Limiter.
    pub(crate) sidechain: bool,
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

pub(crate) const GATE_DIALS: [BuiltinParameter; 7] = [
    BuiltinParameter::GateThreshold,
    BuiltinParameter::GateAttack,
    BuiltinParameter::GateRelease,
    BuiltinParameter::GateHold,
    BuiltinParameter::GateRange,
    BuiltinParameter::GateRatio,
    BuiltinParameter::GateKnee,
];

pub(crate) const LIMITER_DIALS: [BuiltinParameter; 3] = [
    BuiltinParameter::LimiterThreshold,
    BuiltinParameter::LimiterRelease,
    BuiltinParameter::LimiterInputGain,
];

pub(crate) const DELAY_DIALS: [BuiltinParameter; 3] = [
    BuiltinParameter::DelayTime,
    BuiltinParameter::DelayFeedback,
    BuiltinParameter::DelayMix,
];

/// The parameter dials the inspector reserves slots for, keyed by node kind:
/// the Compressor's parameter list plus the shared dynamics and delay lists.
/// EQ dials follow the selected band's shape and are enumerated by the sync's
/// `Eq` arm together with `eq_editor`; every other kind has no builtin rows.
/// `groups` mirrors the sidebar sections that open the Ducker's extra
/// hysteresis and sidechain dials, and the other dynamics kinds' sidechain
/// dials.
///
/// This is the sync side of the visibility contract. The render side consumes
/// the same lists and is pinned to this enumeration by the
/// `builtin_controls` guard test.
pub(crate) fn builtin_dial_rows(id: NodeId, kind: NodeKind, groups: OpenDialGroups) -> Vec<Dial> {
    use BuiltinParameter::*;
    let builtin: &[BuiltinParameter] = match kind {
        NodeKind::Delay => &DELAY_DIALS,
        NodeKind::Ducker => &DUCKER_DIALS,
        NodeKind::Expander => &EXPANDER_DIALS,
        NodeKind::Gate => &GATE_DIALS,
        NodeKind::Limiter => &LIMITER_DIALS,
        NodeKind::Compressor => {
            let mut dials: Vec<Dial> = CompressorParameter::ALL
                .into_iter()
                .map(|parameter| Dial::Compressor(id, parameter))
                .collect();
            if groups.sidechain {
                dials.extend(sidechain_dials(id, DynamicsProcessor::Compressor));
            }
            return dials;
        }
        _ => return Vec::new(),
    };
    let mut dials: Vec<Dial> = builtin
        .iter()
        .map(|parameter| Dial::Builtin(id, *parameter))
        .collect();
    if kind == NodeKind::Ducker && groups.ducker_advanced {
        dials.push(Dial::Builtin(id, DuckerHysteresis));
        dials.extend(sidechain_dials(id, DynamicsProcessor::Ducker));
    }
    if let Some(processor) = DynamicsProcessor::of_kind(kind)
        && processor != DynamicsProcessor::Ducker
        && groups.sidechain
    {
        dials.extend(sidechain_dials(id, processor));
    }
    dials
}

/// The three sidechain dials of `processor` on `id`, in dial-bank order.
pub(crate) fn sidechain_dials(id: NodeId, processor: DynamicsProcessor) -> [Dial; 3] {
    SidechainDial::ALL.map(|dial| Dial::Sidechain(id, processor, dial))
}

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

    /// The hint a refused entry shows: the accepted domain in this dial's
    /// own readout units, the shared dB entry domain for a gain readout, or
    /// the balance grammar for a stereo position.
    fn entry_hint(self) -> String {
        match self.units {
            Units::Pan => balance_entry_hint(),
            Units::Gain => gain_entry_hint(),
            _ => t!(
                "Enter a value from %{min} to %{max}",
                min = self.readout(self.min),
                max = self.readout(self.max),
            )
            .into_owned(),
        }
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

/// The static dial domain of a builtin parameter: its range, default, units,
/// curve and the card knob whose physical step it shares. Every builtin
/// parameter has a fixed schema except `DelayTime`, whose upper bound is the
/// node's own `max_delay_ms` storage setting; `Dial::read` keeps reading that
/// one from the delay schema instead. `None` is returned only for `DelayTime`.
fn builtin_domain(parameter: BuiltinParameter) -> Option<Domain> {
    use BuiltinParameter::*;
    use Units::*;
    let step = 0.01;
    let domain = match parameter {
        GateThreshold => {
            Domain::new(-120., 0., -40., false, Db, step).card(KnobControl::GateThreshold)
        }
        GateAttack => Domain::new(0., 5_000., 1., true, Ms, step),
        GateRelease => Domain::new(0., 5_000., 100., true, Ms, step),
        GateHold => Domain::new(0., 5_000., 10., true, Ms, step),
        GateRange => Domain::new(-120., 0., -80., false, Db, step),
        GateRatio => Domain::new(1., 100., 100., true, Ratio, step),
        GateKnee => Domain::new(0., 60., 0., false, Db, step),
        ExpanderThreshold => {
            Domain::new(-120., 0., -40., false, Db, step).card(KnobControl::ExpanderThreshold)
        }
        ExpanderAttack => Domain::new(0., 5_000., 5., true, Ms, step),
        ExpanderRelease => Domain::new(0., 5_000., 150., true, Ms, step),
        ExpanderHold => Domain::new(0., 5_000., 50., true, Ms, step),
        ExpanderRange => Domain::new(-120., 0., -24., false, Db, step),
        ExpanderRatio => {
            Domain::new(1., 20., 2., true, Ratio, step).card(KnobControl::ExpanderRatio)
        }
        ExpanderKnee => Domain::new(0., 60., 6., false, Db, step),
        DuckerThreshold => {
            Domain::new(-80., 0., -32., false, Db, step).card(KnobControl::DuckerThreshold)
        }
        DuckerDepth => Domain::new(0., 60., 12., false, Db, step).card(KnobControl::DuckerDepth),
        DuckerAttack => Domain::new(0., 500., 20., true, Ms, step),
        DuckerHold => Domain::new(0., 3_000., 250., true, Ms, step),
        DuckerRelease => Domain::new(10., 5_000., 500., true, Ms, step),
        DuckerHysteresis => Domain::new(0., 24., 3., false, Db, step),
        LimiterThreshold => {
            Domain::new(-60., 0., -1., false, Db, step).card(KnobControl::LimiterThreshold)
        }
        LimiterRelease => Domain::new(0., 5_000., 50., true, Ms, step),
        LimiterInputGain => Domain::new(-60., 60., 0., false, Db, step),
        DelayTime => return None,
        DelayFeedback => Domain::new(-0.999, 0.999, 0., false, Percent, step),
        DelayMix => Domain::new(0., 1., 1., false, Percent, step).card(KnobControl::DelayMix),
        EqFrequency(_) => Domain::new(20., 20_000., 1_000., true, Hz, step),
        EqGain(_) => Domain::new(-24., 24., 0., false, Db, step),
        EqQ(_) => Domain::new(0.1, 20., 1., true, Plain, step),
    };
    Some(domain)
}

/// The Compressor dial domain for `parameter`, from the engine's fixed
/// compressor schema. The threshold and ratio dials carry the card knob's
/// physical wheel step; the other parameters keep the generic sweep step.
fn compressor_domain(parameter: CompressorParameter) -> Domain {
    use CompressorParameter::*;
    let (min, max, default, curved, units) = match parameter {
        InputGain => (-60., 60., 0., false, Units::Db),
        Threshold => (-120., 24., -18., false, Units::Db),
        Ratio => (1., 100., 4., true, Units::Ratio),
        Attack => (0., 60_000., 10., true, Units::Ms),
        Release => (0., 60_000., 100., true, Units::Ms),
        Hold => (0., 60_000., 0., true, Units::Ms),
        Knee => (0., 60., 6., false, Units::Db),
        MakeupGain => (-60., 60., 0., false, Units::Db),
        OutputGain => (-60., 60., 0., false, Units::Db),
        Mix => (0., 1., 1., false, Units::Percent),
    };
    let domain = Domain::new(min, max, default, curved, units, 0.01);
    match parameter {
        Threshold => domain.card(KnobControl::CompressorThreshold),
        Ratio => domain.card(KnobControl::CompressorRatio),
        _ => domain,
    }
}

/// The sidechain dials' fixed domains for every dynamics processor: the
/// conditioner's frequency range for the two filters and the stereo link's
/// 0..1 amount, with the defaults from `SidechainSettings::default()`. The
/// same three parameters share one schema on all five kernels (pinned by
/// `builtin_dial_constants_match_the_engine_schemas`).
fn sidechain_domain(dial: SidechainDial) -> Domain {
    let step = 0.01;
    match dial {
        SidechainDial::HighPass => Domain::new(20., 20_000., 80., true, Units::Hz, step),
        SidechainDial::LowPass => Domain::new(20., 20_000., 12_000., true, Units::Hz, step),
        SidechainDial::Link => Domain::new(0., 1., 1., false, Units::Percent, step),
    }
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
            Self::Sidechain(_, processor, dial) => {
                format!("{}-{}", sidechain_key_prefix(processor), dial.key_suffix())
            }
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
            Self::Sidechain(_, _, dial) => match dial {
                SidechainDial::HighPass => t!("High-pass"),
                SidechainDial::LowPass => t!("Low-pass"),
                SidechainDial::Link => t!("Stereo link"),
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
        let (domain, value) = match self {
            Self::Balance(id) => (Domain::stereo(), graph.node(id)?.mixer.balance),
            Self::Gain(id) => (
                Domain::new(-72., 24., 0., false, Units::Gain, 0.01).card(KnobControl::GainLevel),
                gain_to_db(graph.node(id)?.gain),
            ),
            Self::Pan(id) => (Domain::stereo(), graph.node(id)?.pan),
            Self::Tone(id) => {
                let Some(InputSelection::Tone { frequency_hz }) = graph.node(id)?.source else {
                    return None;
                };
                (
                    Domain::new(1., 23_999., 440., true, Units::Hz, 0.01)
                        .card(KnobControl::ToneFrequency),
                    frequency_hz,
                )
            }
            Self::Compressor(id, parameter) => (
                compressor_domain(parameter),
                graph.node(id)?.compressor.value(parameter),
            ),
            Self::Sidechain(id, processor, dial) => {
                let settings = processor.sidechain_on(graph.kind_of(id)?, graph.node(id)?)?;
                let BuiltinValue::Float(value) = dial.parameter().get(settings) else {
                    return None;
                };
                (sidechain_domain(dial), value)
            }
            Self::Builtin(id, parameter) => {
                let state = &graph.node(id)?.builtin;
                let (domain, value) = match parameter {
                    EqFrequency(band_id) | EqGain(band_id) | EqQ(band_id) => {
                        let settings = state.eq()?;
                        let band = settings.bands.iter().find(|band| band.id == band_id)?;
                        let value = match parameter {
                            EqFrequency(_) => band.frequency_hz,
                            EqGain(_) => band.gain_db,
                            _ => band.q,
                        };
                        (builtin_domain(parameter)?, value)
                    }
                    DelayTime => {
                        let settings = state.delay()?;
                        // The upper bound is this node's storage setting, not a
                        // schema constant: keep reading this one parameter's
                        // domain from the delay schema.
                        let ParamDomain::Float { min, max } =
                            Delay::parameters(ProcessorId(0), *settings)[0].domain
                        else {
                            return None;
                        };
                        let domain = Domain::new(
                            min,
                            max,
                            DelaySettings::default().delay_ms,
                            true,
                            Units::Ms,
                            0.01,
                        )
                        .card(KnobControl::DelayTime);
                        (domain, settings.delay_ms)
                    }
                    DelayFeedback => (builtin_domain(parameter)?, state.delay()?.feedback),
                    DelayMix => (builtin_domain(parameter)?, state.delay()?.mix),
                    DuckerThreshold | DuckerDepth | DuckerAttack | DuckerHold | DuckerRelease
                    | DuckerHysteresis => {
                        let settings = state.ducker()?;
                        let value = match parameter {
                            DuckerThreshold => settings.threshold_db,
                            DuckerDepth => settings.depth_db,
                            DuckerAttack => settings.attack_ms,
                            DuckerHold => settings.hold_ms,
                            DuckerRelease => settings.release_ms,
                            _ => settings.hysteresis_db,
                        };
                        (builtin_domain(parameter)?, value)
                    }
                    ExpanderThreshold | ExpanderAttack | ExpanderRelease | ExpanderHold
                    | ExpanderRange | ExpanderRatio | ExpanderKnee => {
                        let settings = state.expander()?;
                        let value = match parameter {
                            ExpanderThreshold => settings.threshold_db,
                            ExpanderAttack => settings.attack_ms,
                            ExpanderRelease => settings.release_ms,
                            ExpanderHold => settings.hold_ms,
                            ExpanderRange => settings.range_db,
                            ExpanderRatio => settings.ratio,
                            _ => settings.knee_db,
                        };
                        (builtin_domain(parameter)?, value)
                    }
                    GateThreshold | GateAttack | GateRelease | GateHold | GateRange | GateRatio
                    | GateKnee => {
                        let settings = state.gate()?;
                        let value = match parameter {
                            GateThreshold => settings.threshold_db,
                            GateAttack => settings.attack_ms,
                            GateRelease => settings.release_ms,
                            GateHold => settings.hold_ms,
                            GateRange => settings.range_db,
                            GateRatio => settings.ratio,
                            _ => settings.knee_db,
                        };
                        (builtin_domain(parameter)?, value)
                    }
                    LimiterThreshold | LimiterRelease | LimiterInputGain => {
                        let settings = state.limiter()?;
                        let value = match parameter {
                            LimiterThreshold => settings.threshold_db,
                            LimiterRelease => settings.release_ms,
                            _ => settings.input_gain_db,
                        };
                        (builtin_domain(parameter)?, value)
                    }
                };
                (domain, value)
            }
            Self::SendGain(id) => (
                Domain::new(-72., 24., 0., false, Units::Gain, 0.01),
                gain_to_db(graph.graph.get_edge(id).ok()?.params().gain),
            ),
            Self::SendPan(id) => (
                Domain::stereo(),
                graph.graph.get_edge(id).ok()?.params().pan,
            ),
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
            Self::Sidechain(node, processor, dial) => GraphEdit::SetSidechainParameter {
                node,
                processor,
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

/// Retain only the entries of an editor family whose key is still alive.
/// Shared by the mixer's editor families and the inspector's dial slots so a
/// family's map and its editing flag are cleaned with the same predicate.
/// `alive` receives the value too, because the inspector cancels a removed
/// dial's drag before dropping its slot.
pub(crate) fn retain_families<K: Ord, V>(
    map: &mut BTreeMap<K, V>,
    alive: impl FnMut(&K, &mut V) -> bool,
) {
    map.retain(alive);
}

/// Drop an editing flag whose target is no longer alive.
pub(crate) fn clear_editing<K>(editing: &mut Option<K>, alive: impl Fn(&K) -> bool) {
    if editing.as_ref().is_some_and(|key| !alive(key)) {
        *editing = None;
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
    /// The open dial editor refused its text: the editor stays mounted on
    /// the user's text with the danger underline, and this is the accepted
    /// range to show (the mixer families keep the same state in
    /// `MixerPresentation::refused_entry`).
    pub(crate) refused: Option<SharedString>,
    pub(crate) slots: BTreeMap<Dial, SliderSlot>,
    pub(crate) eq_selection: Option<(NodeId, u8)>,
    pub(crate) eq_drag: Option<EqDrag>,
    pub(crate) eq_hover: Option<(NodeId, gpui_kit::Point<Pixels>)>,
    pub(crate) eq_shape_menu: Option<NodeId>,
    pub(crate) eq_expanded: Option<NodeId>,
    pub(crate) eq_db_range: super::eq_editor::EqDbRange,
    pub(crate) spectrum_hover: Option<(NodeId, gpui_kit::Point<Pixels>)>,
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
                ) && let Some(dial) = inspector.dials.editing
                {
                    let text = inspector.dials.input.read(cx).value().to_string();
                    if let Some(shell) = shell.upgrade() {
                        // The inspector entity is leased here (this is its
                        // own event handler), so the shell only parses and
                        // dispatches; the flag and the refusal settle below.
                        let (outcome, hint) = shell.update(cx, |shell, cx| {
                            shell.submit_inspector_dial_text(dial, &text, cx)
                        });
                        settle_dial_entry(&mut inspector.dials, outcome, hint);
                    }
                    cx.notify();
                }
            },
        )
        .detach();
        Self {
            input,
            editing: None,
            refused: None,
            slots: BTreeMap::new(),
            eq_selection: None,
            eq_drag: None,
            eq_hover: None,
            eq_shape_menu: None,
            eq_expanded: None,
            eq_db_range: super::eq_editor::EqDbRange::default(),
            spectrum_hover: None,
            dynamics_drag: None,
        }
    }
}

/// Settles the inspector's dial editor after a commit attempt: a refusal
/// keeps the editor open on its text and records the hint; a valid entry —
/// committed or unchanged — closes it and lifts any earlier refusal.
pub(crate) fn settle_dial_entry(
    dials: &mut InspectorDials,
    outcome: EntryOutcome,
    hint: Option<String>,
) {
    match outcome {
        EntryOutcome::Other => {}
        EntryOutcome::Refused => dials.refused = hint.map(SharedString::from),
        EntryOutcome::Unchanged | EntryOutcome::Committed => {
            dials.editing = None;
            dials.refused = None;
        }
    }
}

impl StudioShell {
    /// Parses and applies an inspector dial entry: the outcome plus, for a
    /// refusal, the hint to show. The caller owns the editing flag and the
    /// refusal slot, because this may run inside the inspector entity's own
    /// event handler (which cannot re-enter that entity).
    fn submit_inspector_dial_text(
        &mut self,
        dial: Dial,
        text: &str,
        cx: &mut App,
    ) -> (EntryOutcome, Option<String>) {
        let mut outcome = EntryOutcome::Other;
        let mut hint = None;
        self.state.update(cx, |state, _| {
            let graph = &state.snapshot.graph;
            let Some((domain, current)) = dial.read(graph) else {
                return;
            };
            match domain.parse(text, matches!(dial, Dial::SendGain(_))) {
                Some(value) if value == current => outcome = EntryOutcome::Unchanged,
                Some(value) => {
                    outcome = match dial.request(graph, value) {
                        Some(request) => {
                            state.dispatch(request);
                            EntryOutcome::Committed
                        }
                        None => EntryOutcome::Unchanged,
                    };
                }
                None => {
                    outcome = EntryOutcome::Refused;
                    hint = Some(domain.entry_hint());
                }
            }
        });
        (outcome, hint)
    }

    /// The outside-press commit of the inspector's open dial editor, the
    /// same parse as its Enter and blur.
    pub(crate) fn commit_inspector_dial(&mut self, cx: &mut App) -> bool {
        let Some(dial) = self.inspector.read(cx).dials.editing else {
            return false;
        };
        let text = self
            .inspector
            .read(cx)
            .dials
            .input
            .read(cx)
            .value()
            .to_string();
        let (outcome, hint) = self.submit_inspector_dial_text(dial, &text, cx);
        self.inspector.update(cx, |inspector, _| {
            settle_dial_entry(&mut inspector.dials, outcome, hint);
        });
        true
    }

    pub(crate) fn sync_inspector_dials(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let snapshot = self.state.read(cx).snapshot.clone();
        let graph = &snapshot.graph;
        let mut dials = Vec::new();
        if self.chrome.inspector_open && !self.presentation.workspace.is_settings() {
            let page = self.presentation.page();
            if matches!(page, Page::Graph | Page::Mixer | Page::Matrix)
                && self.selection.route.is_none()
                && let Some(id) = self.selection.node
                && let Ok(node) = graph.graph.get_node(id)
            {
                if node.channels() == 2 {
                    dials.push(Dial::Balance(id));
                }
                use BuiltinParameter::*;
                match node.kind() {
                    NodeKind::Source => {
                        dials.push(Dial::Tone(id));
                    }
                    NodeKind::Gain => {
                        dials.push(Dial::Gain(id));
                    }
                    NodeKind::Pan => {
                        dials.push(Dial::Pan(id));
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
                    }
                    kind => {
                        let inspector = self.inspector.read(cx);
                        let groups = OpenDialGroups {
                            ducker_advanced: inspector.section_open(
                                crate::ui::inspector::InspectorSection::DuckerAdvanced,
                            ),
                            sidechain: inspector
                                .section_open(crate::ui::inspector::InspectorSection::Sidechain),
                        };
                        dials.extend(builtin_dial_rows(id, kind, groups));
                    }
                }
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
            let alive = |dial: &Dial| rows.iter().any(|(key, _, _)| key == dial);
            retain_families(&mut inspector.dials.slots, |dial, slot| {
                let keep = alive(dial);
                if !keep {
                    slot.cancel_drag();
                }
                keep
            });
            clear_editing(&mut inspector.dials.editing, alive);
            if inspector.dials.editing.is_none() {
                inspector.dials.refused = None;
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

/// The dial readout's type: `Mono/Value` (audit 03 §3.3: 11 → 12 / 16 /
/// 600). `editable_value` takes the size and the call site the weight; the
/// editor keeps its own line box, so the text neither moves nor resizes
/// when the editor opens.
const READOUT: theme::TextStyle = theme::text::style(theme::TextRole::Value);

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
    let (label, hint) = if let Some((id, family)) = legacy {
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
        let state = EditState::of(
            editing == Some(id),
            shell.mixer.presentation.refused_entry.as_deref(),
        );
        let hint = match state {
            EditState::Refused(hint) => Some(hint.to_owned()),
            EditState::Open | EditState::Closed => None,
        };
        (
            editable_value(
                label_key,
                readout,
                state,
                input,
                start_value_edit(this, EditSurface::Inspector, family, id, move |graph| {
                    let (_, current) = dial.read(graph).expect("editing current dial");
                    match family {
                        EditableValueFamily::Balance => balance_text(current),
                        EditableValueFamily::NodeGain => gain_db_text(gain_from_db(current)),
                        _ => current.to_string(),
                    }
                }),
                px(READOUT.size),
                TextAlign::Center,
            ),
            hint,
        )
    } else {
        let inspector = shell.inspector.read(cx);
        let state = EditState::of(
            inspector.dials.editing == Some(dial),
            inspector.dials.refused.as_deref(),
        );
        let hint = match state {
            EditState::Refused(hint) => Some(hint.to_owned()),
            EditState::Open | EditState::Closed => None,
        };
        (
            editable_value(
                key.clone(),
                readout,
                state,
                &inspector.dials.input,
                move |_, window, cx| {
                    let input = this.update(cx, |shell, cx| {
                        shell.cancel_open_entries(cx);
                        let (domain, value) = dial.read(&shell.state.read(cx).snapshot.graph)?;
                        let input = shell.inspector.update(cx, |inspector, _| {
                            inspector.dials.refused = None;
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
                px(READOUT.size),
                TextAlign::Center,
            ),
            hint,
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
                // The dial's label reads as `Label` (audit 03 §3.3:
                // 11 → 12 / 16 / 400); the column truncates a long one.
                .text_role(theme::TextRole::Label)
                .text_color(theme::fg::SECONDARY)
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
                .font_weight(READOUT.weight)
                .text_color(theme::fg::PRIMARY)
                .hover(|style| style.text_color(theme::border::FOCUS))
                .gpui_test_observe(),
        )
        // A refused entry shows its accepted range under the readout; the
        // column has room for it, unlike the compact strip boxes.
        .when_some(hint.as_deref(), |column, hint| {
            column.child(entry_hint_line(hint).max_w(px(88.)).text_center())
        })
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
    use super::{
        Dial, Domain, OpenDialGroups, SidechainDial, Units, WheelStep, builtin_dial_rows,
        builtin_domain, compressor_domain, sidechain_dials, sidechain_domain, sidechain_key_prefix,
    };
    use crate::service::{
        BuiltinParameter, BuiltinState, BuiltinValue, CompressorParameter, CompressorState,
        DynamicsProcessor, GraphNodeState, GraphSnapshot, InputSelection, MixerState,
        SidechainParameter,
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
    /// knob rather than a second sweep-relative amount.
    #[cfg(feature = "gpui-test")]
    #[gpui_kit::test]
    fn inspector_rows_carry_the_card_step_for_shared_parameters(cx: &mut gpui_kit::TestAppContext) {
        let mut context = crate::service::ServiceContext::default();
        context
            .graph
            .edit(crate::service::GraphEdit::AddNode {
                kind: moiren_core::graph::NodeKind::Gain,
                channels: 2,
            })
            .expect("gain node");
        context
            .graph
            .edit(crate::service::GraphEdit::AddNode {
                kind: moiren_core::graph::NodeKind::Pan,
                channels: 2,
            })
            .expect("pan node");
        let runtime = crate::ui::shell::test_harness::test_shell_with(cx, context).2;
        let handle = runtime.handle();
        let snapshot = crate::ui::shell::test_harness::initial_projection(&handle);
        let graph: &GraphSnapshot = &snapshot.graph;
        let node = |kind| {
            graph
                .graph
                .nodes()
                .iter()
                .find(|node| node.kind() == kind)
                .expect("seeded node")
                .id()
        };
        let (fold, pan, gain) = (
            graph.nodes[0].id,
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

    /// The static dial domains restate the engine schemas so `Dial::read`
    /// no longer rebuilds a parameter table per row. Pin them to the engine
    /// tables: a range or default change on either side fails here.
    #[test]
    fn builtin_dial_constants_match_the_engine_schemas() {
        use crate::service::BuiltinParameter::*;
        use moiren_core::protocol::{ParamValue, ProcessorId};
        use moiren_engine::control::{ParamDomain, ParamSpec};
        use moiren_engine::processor::{
            Compressor, CompressorSettings, Delay, Ducker, DuckerSettings, Eq, EqSettings,
            Expander, ExpanderSettings, Gate, GateSettings, Limiter, LimiterSettings,
            SidechainSettings,
        };

        fn assert_float(domain: Domain, spec: &ParamSpec, label: &str) {
            let ParamDomain::Float { min, max } = spec.domain else {
                panic!("{label}: engine schema is not a float domain");
            };
            let ParamValue::Float(initial) = spec.initial else {
                panic!("{label}: engine schema does not start from a float");
            };
            assert_eq!((domain.min, domain.max), (min, max), "{label}: range");
            assert_eq!(domain.default, initial, "{label}: default");
        }

        let processor = ProcessorId(32_000);
        let gate = Gate::parameters(processor, GateSettings::default());
        let expander = Expander::parameters(processor, ExpanderSettings::default());
        let ducker = Ducker::parameters(processor, DuckerSettings::default());
        let limiter = Limiter::parameters(processor, LimiterSettings::default());
        let delay = Delay::parameters(processor, DelaySettings::default());
        let eq = Eq::parameters(processor, &EqSettings::default());
        let compressor = Compressor::parameters(processor, CompressorSettings::default());
        let check = |parameter: BuiltinParameter, specs: &[ParamSpec]| {
            let spec = specs
                .iter()
                .find(|spec| spec.key.parameter == parameter.id())
                .unwrap_or_else(|| panic!("{parameter:?}: the engine schema has no spec"));
            let domain = builtin_domain(parameter)
                .unwrap_or_else(|| panic!("{parameter:?}: no static dial domain"));
            assert_float(domain, spec, &format!("{parameter:?}"));
        };
        for parameter in [
            GateThreshold,
            GateAttack,
            GateRelease,
            GateHold,
            GateRange,
            GateRatio,
            GateKnee,
        ] {
            check(parameter, &gate[..]);
        }
        for parameter in [
            ExpanderThreshold,
            ExpanderAttack,
            ExpanderRelease,
            ExpanderHold,
            ExpanderRange,
            ExpanderRatio,
            ExpanderKnee,
        ] {
            check(parameter, &expander[..]);
        }
        for parameter in [
            DuckerThreshold,
            DuckerDepth,
            DuckerAttack,
            DuckerHold,
            DuckerRelease,
            DuckerHysteresis,
        ] {
            check(parameter, &ducker[..]);
        }
        for parameter in [LimiterThreshold, LimiterRelease, LimiterInputGain] {
            check(parameter, &limiter[..]);
        }
        for parameter in [DelayFeedback, DelayMix] {
            check(parameter, &delay[..]);
        }
        assert!(
            builtin_domain(DelayTime).is_none(),
            "the delay time's upper bound is the node's storage setting"
        );
        for parameter in [EqFrequency(0), EqGain(0), EqQ(0)] {
            check(parameter, &eq[..]);
        }
        // One sidechain schema on all five kernels (design 27, R-ar): the
        // shared dial domains pin against each processor's own table, and
        // the static defaults are the conditioner's.
        let tables = [
            (DynamicsProcessor::Compressor, &compressor[..]),
            (DynamicsProcessor::Gate, &gate[..]),
            (DynamicsProcessor::Expander, &expander[..]),
            (DynamicsProcessor::Ducker, &ducker[..]),
            (DynamicsProcessor::Limiter, &limiter[..]),
        ];
        for (processor, specs) in tables {
            for dial in SidechainDial::ALL {
                let spec = specs
                    .iter()
                    .find(|spec| spec.key.parameter == dial.parameter().id(processor))
                    .unwrap_or_else(|| {
                        panic!("{processor:?}: the engine schema has no spec for {dial:?}")
                    });
                assert_float(
                    sidechain_domain(dial),
                    spec,
                    &format!("{processor:?} {dial:?}"),
                );
            }
        }
        let defaults = SidechainSettings::default();
        assert_eq!(
            sidechain_domain(SidechainDial::HighPass).default,
            defaults.hpf_freq_hz
        );
        assert_eq!(
            sidechain_domain(SidechainDial::LowPass).default,
            defaults.lpf_freq_hz
        );
        assert_eq!(
            sidechain_domain(SidechainDial::Link).default,
            defaults.stereo_link
        );
        for parameter in CompressorParameter::ALL {
            let spec = compressor
                .iter()
                .find(|spec| spec.key.parameter == parameter.id())
                .expect("the compressor schema carries every parameter");
            assert_float(
                compressor_domain(parameter),
                spec,
                &format!("{parameter:?}"),
            );
        }
    }

    /// The sidechain dials carry stable element ids per processor: the
    /// Ducker's keep their historical ids (the headless Ducker test reads
    /// them), and the other four kinds get their own prefix so one
    /// inspector never addresses another processor's dial. Every one edits
    /// through the shared typed channel, naming its owner.
    #[test]
    fn sidechain_dials_carry_processor_prefixed_ids_and_sync_with_their_section() {
        let id = LogicalGraph::new()
            .create_node(NodeKind::Gate, 2)
            .expect("throwaway gate node");
        let snapshot = shared_parameter_snapshot().0;
        for (processor, prefix) in [
            (DynamicsProcessor::Compressor, "compressor"),
            (DynamicsProcessor::Gate, "gate"),
            (DynamicsProcessor::Expander, "expander"),
            (DynamicsProcessor::Ducker, "ducker"),
            (DynamicsProcessor::Limiter, "limiter"),
        ] {
            assert_eq!(sidechain_key_prefix(processor), prefix);
            let [high, low, link] = sidechain_dials(id, processor);
            assert_eq!(high.key(), format!("{prefix}-hpf-freq"));
            assert_eq!(low.key(), format!("{prefix}-lpf-freq"));
            assert_eq!(link.key(), format!("{prefix}-link"));
            let owner = match link.request(&snapshot, 0.5) {
                Some(crate::service::AppRequest::EditGraph(
                    crate::service::GraphEdit::SetSidechainParameter {
                        processor: owner,
                        parameter: SidechainParameter::Link,
                        value: BuiltinValue::Float(0.5),
                        ..
                    },
                )) => owner,
                other => panic!("{prefix}: unexpected request {other:?}"),
            };
            assert_eq!(owner, processor);
        }
        // The sync enumerates the sidechain dials exactly when the
        // processor's section is open. The Ducker's live in its Advanced
        // group instead, so the Sidechain section adds nothing to it.
        let open = OpenDialGroups {
            sidechain: true,
            ..OpenDialGroups::default()
        };
        for (processor, kind) in [
            (DynamicsProcessor::Compressor, NodeKind::Compressor),
            (DynamicsProcessor::Gate, NodeKind::Gate),
            (DynamicsProcessor::Expander, NodeKind::Expander),
            (DynamicsProcessor::Limiter, NodeKind::Limiter),
        ] {
            let closed = builtin_dial_rows(id, kind, OpenDialGroups::default());
            assert!(
                closed
                    .iter()
                    .all(|dial| !matches!(dial, Dial::Sidechain(..))),
                "{kind:?}: a closed section reserves no sidechain dial"
            );
            let shown = builtin_dial_rows(id, kind, open);
            assert_eq!(shown.len(), closed.len() + 3);
            assert!(shown.ends_with(&sidechain_dials(id, processor)));
        }
        assert_eq!(
            builtin_dial_rows(id, NodeKind::Ducker, OpenDialGroups::default()),
            builtin_dial_rows(id, NodeKind::Ducker, open)
        );
        let advanced = builtin_dial_rows(
            id,
            NodeKind::Ducker,
            OpenDialGroups {
                ducker_advanced: true,
                ..OpenDialGroups::default()
            },
        );
        assert!(advanced.ends_with(&sidechain_dials(id, DynamicsProcessor::Ducker)));
    }

    /// DelayTime is the one builtin parameter whose schema is not static: the
    /// delay schema's upper bound is the node's own storage setting, so that
    /// row keeps reading the schema instead of a constant.
    #[test]
    fn delay_time_domain_follows_the_nodes_storage_bound() {
        let (mut snapshot, ids) = shared_parameter_snapshot();
        for node in &mut snapshot.nodes {
            if node.id == ids.delay
                && let BuiltinState::Delay(settings) = &mut node.builtin
            {
                settings.max_delay_ms = 5_000.;
            }
        }
        let (domain, value) = Dial::Builtin(ids.delay, BuiltinParameter::DelayTime)
            .read(&snapshot)
            .expect("the delay time dial row");
        assert_eq!((domain.min, domain.max), (0., 5_000.));
        assert_eq!(domain.default, DelaySettings::default().delay_ms);
        assert_eq!(value, DelaySettings::default().delay_ms);
    }

    /// The shared editor-family helpers keep a family's map and its editing
    /// flag in step: the flag clears only when its target is gone, and an
    /// editing target that is still alive stays open.
    #[test]
    fn retain_families_and_clear_editing_share_the_alive_predicate() {
        use super::{clear_editing, retain_families};
        let mut family = std::collections::BTreeMap::from([(1u32, "one"), (2u32, "two")]);
        let mut editing = Some(2u32);
        retain_families(&mut family, |id, _| *id != 2);
        clear_editing(&mut editing, |id| family.contains_key(id));
        assert_eq!(family.len(), 1);
        assert!(family.contains_key(&1));
        assert_eq!(editing, None);

        editing = Some(1);
        clear_editing(&mut editing, |id| family.contains_key(id));
        assert_eq!(editing, Some(1));
    }
}
