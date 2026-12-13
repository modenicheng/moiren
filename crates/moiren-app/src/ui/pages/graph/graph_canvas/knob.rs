//! Canvas-knob value math shared by projection, painting, and gestures
//! (design 18 B3). The knob works in a control's native domain — dB for
//! gain, linear for pan, log-Hz for tone frequency, ms for delay — and
//! every adjustment the gestures produce goes through the same `GraphEdit`
//! the inspector dispatches, so undo coalescing and live-parameter routing
//! behave identically on both surfaces.

use crate::service::{
    BuiltinParameter, CompressorParameter, GraphEdit, GraphNodeState, InputSelection,
};
use crate::ui::widgets::fader::{FaderScale, send_gain, send_value};
use gpui_kit::{Axis, Pixels, Point};
use moiren_core::graph::NodeId;

/// Full vertical sweep of a knob drag, in window pixels.
pub const DRAG_SWEEP_PX: f64 = 200.;

/// Screen-space fader travel with extra grip area around the slim cap.
#[derive(Clone, Copy)]
pub struct FaderAxis {
    orientation: Axis,
    start: f32,
    span: f32,
    half_grip: f32,
}

impl FaderAxis {
    pub fn new(left: f32, width: f32, scale: f32) -> Self {
        Self::with_orientation(
            left,
            width,
            crate::ui::theme::card::FADER_GRAB_W * scale,
            Axis::Horizontal,
        )
    }

    pub fn vertical(top: f32, height: f32, scale: f32) -> Self {
        Self::with_orientation(
            top,
            height,
            crate::ui::theme::card::VIRTUAL_INPUT_FADER_GRAB * scale,
            Axis::Vertical,
        )
    }

    fn with_orientation(origin: f32, extent: f32, grip: f32, orientation: Axis) -> Self {
        let extent = extent.max(0.);
        let half_grip = grip.min(extent) / 2.;
        let span = extent - 2. * half_grip;
        let (start, span) = match orientation {
            Axis::Horizontal => (origin + half_grip, span),
            Axis::Vertical => (origin + extent - half_grip, -span),
        };
        Self {
            orientation,
            start,
            span,
            half_grip,
        }
    }

    pub fn orientation(self) -> Axis {
        self.orientation
    }

    pub fn coordinate(self, position: Point<Pixels>) -> f32 {
        f32::from(match self.orientation {
            Axis::Horizontal => position.x,
            Axis::Vertical => position.y,
        })
    }

    pub fn center(self, fraction: f32) -> f32 {
        self.start + self.span * fraction
    }

    pub fn fraction(self, coordinate: f32) -> f64 {
        if self.span == 0. {
            return 0.;
        }
        f64::from(((coordinate - self.start) / self.span).clamp(0., 1.))
    }

    /// Keep the press offset when grabbing the cap; a track press jumps.
    pub fn grab_offset(self, coordinate: f32, fraction: f32) -> Option<f32> {
        let offset = coordinate - self.center(fraction);
        (offset.abs() <= self.half_grip).then_some(offset)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KnobControl {
    /// Gain processor level, worked in dB.
    GainLevel,
    StripLevel,
    VirtualInputGain,
    /// Pan processor position, -1..1.
    PanPosition,
    /// Tone generator frequency, log domain.
    ToneFrequency,
    /// Delay processor time in ms.
    DelayTime,
    DelayMix,
    CompressorThreshold,
    CompressorRatio,
    ExpanderThreshold,
    ExpanderRatio,
    GateThreshold,
    DuckerThreshold,
    DuckerDepth,
    LimiterThreshold,
}

/// One knob's writable projection: what the card paints and where the
/// value goes. Built during projection; gestures only do the math here.
#[derive(Debug, Clone)]
pub struct CardKnob {
    pub control: KnobControl,
    pub label: String,
    pub value_text: String,
    /// 0..1 across the knob's sweep, for the painted arc.
    pub position: f32,
    /// 0..1 where the value arc anchors (see [`KnobSpec::origin`]).
    pub origin: f32,
}

pub struct KnobSpec {
    pub min: f64,
    pub max: f64,
    pub default: f64,
    /// Wheel notch size in the working domain (multiplicative for the
    /// log-domain tone knob).
    pub step: f64,
    pub log: bool,
    /// The sweep fraction the value arc anchors at: 0.0 for floor-anchored
    /// (unipolar) knobs, the neutral point's fraction for bipolar ones —
    /// pan centers at 0.5, gain at its 0 dB unity — so one painter serves
    /// both and a neutral value paints no arc at all.
    pub origin: f64,
}

impl KnobControl {
    pub fn horizontal(self) -> bool {
        matches!(self, Self::GainLevel | Self::StripLevel)
    }

    pub fn fader(self) -> bool {
        self.horizontal() || self == Self::VirtualInputGain
    }

    fn compressor_parameter(self) -> Option<CompressorParameter> {
        match self {
            Self::CompressorThreshold => Some(CompressorParameter::Threshold),
            Self::CompressorRatio => Some(CompressorParameter::Ratio),
            _ => None,
        }
    }

    fn builtin_parameter(self) -> Option<BuiltinParameter> {
        match self {
            Self::DelayTime => Some(BuiltinParameter::DelayTime),
            Self::DelayMix => Some(BuiltinParameter::DelayMix),
            Self::DuckerThreshold => Some(BuiltinParameter::DuckerThreshold),
            Self::DuckerDepth => Some(BuiltinParameter::DuckerDepth),
            Self::ExpanderThreshold => Some(BuiltinParameter::ExpanderThreshold),
            Self::ExpanderRatio => Some(BuiltinParameter::ExpanderRatio),
            Self::GateThreshold => Some(BuiltinParameter::GateThreshold),
            Self::LimiterThreshold => Some(BuiltinParameter::LimiterThreshold),
            _ => None,
        }
    }

    pub fn spec(&self) -> KnobSpec {
        match self {
            Self::VirtualInputGain => KnobSpec {
                min: 0.,
                max: 16.,
                default: 1.,
                step: 1.,
                log: false,
                origin: f64::from(send_value(1.)),
            },
            Self::GainLevel | Self::StripLevel => KnobSpec {
                min: -60.,
                max: 24.,
                default: 0.,
                step: 1.,
                log: false,
                // 0 dB unity sits 60/84 of the way up the sweep.
                origin: 60. / 84.,
            },
            Self::PanPosition => KnobSpec {
                min: -1.,
                max: 1.,
                default: 0.,
                // The shared stereo step: a card pan knob and every other
                // stereo-position control move the same amount per notch.
                step: crate::ui::editors::PAN_STEP,
                log: false,
                origin: 0.5,
            },
            Self::ToneFrequency => KnobSpec {
                min: 1.,
                max: 23_999.,
                default: 440.,
                step: 2f64.powf(1. / 12.),
                log: true,
                origin: 0.,
            },
            Self::DelayTime => KnobSpec {
                min: 0.,
                max: 2_000.,
                default: 250.,
                step: 10.,
                log: false,
                origin: 0.,
            },
            Self::DelayMix => KnobSpec {
                min: 0.,
                max: 1.,
                default: moiren_engine::processor::DelaySettings::default().mix,
                step: 0.025,
                log: false,
                origin: 0.,
            },
            Self::ExpanderThreshold | Self::ExpanderRatio => {
                use moiren_core::protocol::ProcessorId;
                use moiren_engine::{
                    control::ParamDomain,
                    processor::{Expander, ExpanderSettings},
                };
                let settings = ExpanderSettings::default();
                let id = self.builtin_parameter().expect("expander control").id();
                let spec = Expander::parameters(ProcessorId(0), settings)
                    .into_iter()
                    .find(|s| s.key.parameter == id)
                    .expect("expander parameter");
                let ParamDomain::Float { min, max } = spec.domain else {
                    unreachable!("expander dial is a float");
                };
                let ratio = *self == Self::ExpanderRatio;
                KnobSpec {
                    min,
                    max,
                    default: if ratio {
                        settings.ratio
                    } else {
                        settings.threshold_db
                    },
                    step: if ratio { 1.1 } else { 1. },
                    log: ratio,
                    origin: 0.,
                }
            }
            Self::CompressorThreshold | Self::CompressorRatio => {
                let parameter = self.compressor_parameter().expect("compressor control");
                let (min, max) = parameter.range();
                let ratio = *self == Self::CompressorRatio;
                KnobSpec {
                    min,
                    max,
                    default: crate::service::CompressorState::default().value(parameter),
                    step: if ratio { 1.1 } else { 1. },
                    log: ratio,
                    origin: 0.,
                }
            }
            Self::DuckerThreshold
            | Self::DuckerDepth
            | Self::GateThreshold
            | Self::LimiterThreshold => {
                use moiren_core::protocol::ProcessorId;
                use moiren_engine::{
                    control::ParamDomain,
                    processor::{
                        Ducker, DuckerSettings, Gate, GateSettings, Limiter, LimiterSettings,
                    },
                };

                let (default, domain) = if matches!(self, Self::DuckerDepth | Self::DuckerThreshold)
                {
                    let settings = DuckerSettings::default();
                    let id = self.builtin_parameter().expect("ducker control").id();
                    let spec = Ducker::parameters(ProcessorId(0), settings)
                        .into_iter()
                        .find(|s| s.key.parameter == id)
                        .expect("ducker parameter");
                    let default = if *self == Self::DuckerDepth {
                        settings.depth_db
                    } else {
                        settings.threshold_db
                    };
                    (default, spec.domain)
                } else if *self == Self::GateThreshold {
                    let settings = GateSettings::default();
                    (
                        settings.threshold_db,
                        Gate::parameters(ProcessorId(0), settings)[0].domain,
                    )
                } else {
                    let settings = LimiterSettings::default();
                    (
                        settings.threshold_db,
                        Limiter::parameters(ProcessorId(0), settings)[0].domain,
                    )
                };
                let ParamDomain::Float { min, max } = domain else {
                    unreachable!("dB control is a float");
                };
                KnobSpec {
                    min,
                    max,
                    default,
                    step: 1.,
                    log: false,
                    origin: 0.,
                }
            }
        }
    }

    /// The knob's current value from the node state. Digital zero gain
    /// reads as the sweep's floor; the inspector keeps -inf editing.
    pub fn current(&self, state: &GraphNodeState) -> f64 {
        match self {
            Self::VirtualInputGain => state.mixer.gain,
            Self::GainLevel | Self::StripLevel => {
                let gain = if *self == Self::GainLevel {
                    state.gain
                } else {
                    state.mixer.gain
                };
                if gain <= 0. {
                    -60.
                } else {
                    (20. * gain.log10()).clamp(-60., 24.)
                }
            }
            Self::PanPosition => state.pan.clamp(-1., 1.),
            Self::ToneFrequency => match &state.source {
                Some(InputSelection::Tone { frequency_hz }) => frequency_hz.clamp(1., 23_999.),
                _ => 440.,
            },
            Self::DelayTime => state
                .builtin
                .delay()
                .map_or(250., |settings| settings.delay_ms.clamp(0., 2_000.)),
            Self::DelayMix => state
                .builtin
                .delay()
                .map_or(self.spec().default, |settings| settings.mix),
            Self::CompressorThreshold | Self::CompressorRatio => state
                .compressor
                .value(self.compressor_parameter().expect("compressor control")),
            Self::DuckerThreshold => state
                .builtin
                .ducker()
                .map_or_else(|| self.spec().default, |s| s.threshold_db),
            Self::DuckerDepth => state
                .builtin
                .ducker()
                .map_or_else(|| self.spec().default, |s| s.depth_db),
            Self::ExpanderThreshold => state
                .builtin
                .expander()
                .map_or_else(|| self.spec().default, |s| s.threshold_db),
            Self::ExpanderRatio => state
                .builtin
                .expander()
                .map_or_else(|| self.spec().default, |s| s.ratio),
            Self::GateThreshold => state
                .builtin
                .gate()
                .map_or(self.spec().default, |settings| settings.threshold_db),
            Self::LimiterThreshold => state
                .builtin
                .limiter()
                .map_or(self.spec().default, |settings| settings.threshold_db),
        }
    }

    /// The edit a new working value produces, reading companion fields
    /// (feedback/mix for delay) from the current state.
    pub fn edit(&self, node: NodeId, state: &GraphNodeState, value: f64) -> Option<GraphEdit> {
        let spec = self.spec();
        let value = value.clamp(spec.min, spec.max);
        let gain = || {
            if value <= spec.min {
                0.
            } else {
                10f64.powf(value / 20.)
            }
        };
        Some(match self {
            Self::GainLevel => GraphEdit::SetGain { node, gain: gain() },
            Self::StripLevel => GraphEdit::SetStripGain { node, gain: gain() },
            Self::VirtualInputGain => GraphEdit::SetStripGain { node, gain: value },
            Self::PanPosition => GraphEdit::SetPan { node, pan: value },
            Self::ToneFrequency => GraphEdit::BindSource {
                node,
                source: InputSelection::Tone {
                    frequency_hz: value,
                },
            },
            Self::CompressorThreshold | Self::CompressorRatio => GraphEdit::SetCompressor {
                node,
                parameter: self.compressor_parameter()?,
                value,
            },
            control => GraphEdit::SetBuiltinParameter {
                node,
                parameter: control.builtin_parameter()?,
                value: if *control == Self::DelayTime {
                    value.min(state.builtin.delay()?.max_delay_ms)
                } else {
                    value
                },
            },
        })
    }

    /// The sweep clamps to its stops; a snapshot can hold a finite gain
    /// below that range. Only exact zero should be labeled as silence.
    pub(super) fn snapshot_text(self, state: &GraphNodeState, value: f64) -> String {
        use crate::ui::presentation::db_text;
        match self {
            Self::GainLevel => db_text(state.gain),
            Self::StripLevel => db_text(state.mixer.gain),
            _ => self.value_text(value),
        }
    }

    pub fn value_text(&self, value: f64) -> String {
        match self {
            Self::VirtualInputGain => crate::ui::presentation::db_text_bare(value),
            Self::GainLevel | Self::StripLevel if value <= self.spec().min => "−∞ dB".into(),
            Self::GainLevel | Self::StripLevel => format!("{value:+.1} dB"),
            Self::DuckerDepth
            | Self::DuckerThreshold
            | Self::ExpanderThreshold
            | Self::CompressorThreshold
            | Self::GateThreshold
            | Self::LimiterThreshold => {
                format!("{value:.1} dB")
            }
            Self::ExpanderRatio | Self::CompressorRatio => {
                CompressorParameter::Ratio.display(value)
            }
            Self::DelayMix => format!("{:.0}%", value * 100.),
            Self::PanPosition => {
                if value < -0.005 {
                    format!("L {:.0}", -value * 100.)
                } else if value > 0.005 {
                    format!("R {:.0}", value * 100.)
                } else {
                    "C".into()
                }
            }
            Self::ToneFrequency => format!("{value:.0} Hz"),
            Self::DelayTime => format!("{value:.0} ms"),
        }
    }

    /// Position on the 0..1 sweep, log-aware.
    pub fn position(&self, value: f64) -> f32 {
        if *self == Self::VirtualInputGain {
            return send_value(value);
        }
        let spec = self.spec();
        let normalize = |value: f64| {
            if spec.log {
                ((value.max(1e-6).ln() - spec.min.max(1.).ln())
                    / (spec.max.ln() - spec.min.max(1.).ln()))
                .clamp(0., 1.)
            } else {
                ((value - spec.min) / (spec.max - spec.min)).clamp(0., 1.)
            }
        };
        normalize(value) as f32
    }

    /// One wheel notch in the control's working units, before the card's
    /// own clamp: additive for a linear control, multiplicative for a log
    /// one. This is the parameter's physical step — 1 dB of level, 10 ms of
    /// delay, one semitone of tone, one shared [`crate::ui::editors::PAN_STEP`]
    /// of pan — and the inspector dial for the same parameter reads it from
    /// here instead of declaring a second, sweep-relative step, so one notch
    /// moves the same amount on both surfaces.
    ///
    /// The level-bearing [`Self::VirtualInputGain`] is the one exception: it
    /// steps through [`crate::ui::editors::fader_step`] in [`Self::wheel`].
    /// This method is deliberately unclamped: the two surfaces' ranges can
    /// differ (the card's gain fader stops at −60 dB, the inspector's gain
    /// dial at −72 dB), so each caller clamps to its own domain.
    pub(crate) fn wheel_step(self, value: f64, notches: f64) -> f64 {
        let spec = self.spec();
        if spec.log {
            value * spec.step.powf(notches)
        } else {
            value + spec.step * notches
        }
    }

    /// One wheel notch (positive = up = increase), clamped to the card's
    /// range.
    pub fn wheel(&self, value: f64, notches: f64) -> f64 {
        if *self == Self::VirtualInputGain {
            return send_gain(crate::ui::editors::fader_step(
                send_value(value),
                notches as f32,
            ));
        }
        let spec = self.spec();
        self.wheel_step(value, notches).clamp(spec.min, spec.max)
    }

    /// A vertical drag: full sweep across [`DRAG_SWEEP_PX`] pixels, up
    /// increases, log-aware.
    pub fn drag(&self, start: f64, dy: f64) -> f64 {
        self.value_at((self.position(start) as f64 - dy / DRAG_SWEEP_PX).clamp(0., 1.))
    }

    pub fn value_at(self, position: f64) -> f64 {
        if self == Self::VirtualInputGain {
            return FaderScale::gain(1. - position as f32);
        }
        let spec = self.spec();
        let value = if spec.log {
            (spec.min.max(1.).ln() + position * (spec.max.ln() - spec.min.max(1.).ln())).exp()
        } else {
            spec.min + position * (spec.max - spec.min)
        };
        value.clamp(spec.min, spec.max)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fader_cap_stays_hittable_at_both_stops_and_preserves_its_grab_offset() {
        for scale in [0.25, 0.73, 1., 2.] {
            let left = 50.;
            let width = 240. * scale;
            let axis = FaderAxis::new(left, width, scale);
            assert_eq!(axis.fraction(left), 0.);
            assert_eq!(axis.fraction(left + width), 1.);
            for end in [0., 1.] {
                let x = axis.center(end);
                assert_eq!(axis.grab_offset(x, end), Some(0.));
                assert!((axis.fraction(x) - f64::from(end)).abs() < 1e-5);
            }
            let press = axis.center(0.5) + 5. * scale;
            let offset = axis.grab_offset(press, 0.5).unwrap();
            assert!((axis.fraction(press - offset) - 0.5).abs() < 1e-5);
            assert!(axis.grab_offset(axis.center(0.8), 0.5).is_none());
        }
    }

    #[test]
    fn horizontal_and_vertical_fader_axes_share_value_math_and_grab_offset() {
        use gpui_kit::{point, px};

        for scale in [0.25, 0.73, 1., 2.] {
            let horizontal = FaderAxis::new(40., 220. * scale, scale);
            let vertical = FaderAxis::vertical(60., 220. * scale, scale);
            for axis in [horizontal, vertical] {
                let zero = axis.center(0.);
                let one = axis.center(1.);
                assert_eq!(axis.fraction(zero), 0.);
                assert_eq!(axis.fraction(one), 1.);
                assert_eq!(axis.grab_offset(zero, 0.), Some(0.));
                let pressed = axis.center(0.4) + 4. * scale;
                let offset = axis.grab_offset(pressed, 0.4).unwrap();
                assert!((axis.fraction(pressed - offset) - 0.4).abs() < 1e-5);
            }
            assert_eq!(
                vertical.coordinate(point(px(999.), px(vertical.center(0.5)))),
                vertical.center(0.5),
            );
        }
    }

    #[test]
    fn gain_round_trips_through_db_and_respects_the_domain() {
        let control = KnobControl::GainLevel;
        let state = GraphNodeState {
            gain: 0.5,
            ..sample_state()
        };
        let db = control.current(&state);
        assert!((db - (-6.0206)).abs() < 0.001);
        let edit = control.edit(test_node_id(), &state, db).unwrap();
        let GraphEdit::SetGain { gain, .. } = edit else {
            panic!("gain knob edits gain");
        };
        assert!((gain - 0.5).abs() < 0.001);
        // Digital zero reads as the floor and the wheel clamps there.
        let state = GraphNodeState {
            gain: 0.,
            ..sample_state()
        };
        assert_eq!(control.current(&state), -60.);
        assert_eq!(control.wheel(-60., -1.), -60.);
        assert!((control.wheel(-60., 1.) - -59.).abs() < 0.001);
    }

    #[test]
    fn a_finite_gain_at_the_card_stop_is_not_silence() {
        for control in [KnobControl::GainLevel, KnobControl::StripLevel] {
            let mut state = sample_state();
            for (gain, expected) in [(0., "−∞ dB"), (0.001, "-60.0 dB"), (1e-6, "-120.0 dB")] {
                state.gain = gain;
                state.mixer.gain = gain;
                let value = control.current(&state);
                assert_eq!(control.position(value), 0.);
                assert_eq!(control.snapshot_text(&state, value), expected);
            }
        }
    }

    #[test]
    fn tone_drag_and_wheel_stay_log_uniform_and_inside_the_domain() {
        let control = KnobControl::ToneFrequency;
        // Dragging the dial to the top of the sweep reaches the ceiling
        // from anywhere; twelve wheel semitones make an octave.
        let to_top = -(1. - control.position(110.) as f64) * DRAG_SWEEP_PX;
        let low = control.drag(110., to_top);
        assert!((low - 23_999.).abs() < 1.);
        let octave = control.wheel(440., 12.);
        assert!((octave - 880.).abs() < 0.5, "{octave}");
        assert_eq!(control.wheel(440., 0.), 440.);
        // Drags stay inside 1 Hz .. 23 999 Hz.
        assert_eq!(control.drag(440., DRAG_SWEEP_PX), 1.);
    }

    #[test]
    fn value_arcs_anchor_at_the_floor_or_the_neutral_point() {
        // Bipolar knobs paint no arc at their neutral value: pan centers,
        // gain anchors at 0 dB unity; floor-anchored knobs fill from 0.
        assert_eq!(KnobControl::PanPosition.spec().origin, 0.5);
        let gain = KnobControl::GainLevel;
        assert!((gain.spec().origin as f32 - gain.position(0.)).abs() < 1e-6);
        assert_eq!(KnobControl::ToneFrequency.spec().origin, 0.);
        assert_eq!(KnobControl::DelayTime.spec().origin, 0.);
    }

    #[test]
    fn pan_and_delay_wheel_and_default_reset() {
        let pan = KnobControl::PanPosition;
        assert!((pan.wheel(0., 1.) - 0.025).abs() < 1e-9);
        assert_eq!(pan.wheel(0.9, 100.), 1.);
        assert_eq!(pan.spec().default, 0.);
        let delay = KnobControl::DelayTime;
        assert!((delay.wheel(250., -1.) - 240.).abs() < 1e-9);
        assert_eq!(delay.wheel(250., -1e5), 0.);
    }

    /// The physical step every knob declares, in its own working units. The
    /// inspector dials for these same parameters read these values through
    /// [`KnobControl::wheel_step`]; this test is the one place the numbers are
    /// pinned, so a card-only change cannot quietly desynchronize the two
    /// surfaces.
    #[test]
    fn each_knob_steps_its_parameter_by_the_documented_physical_amount() {
        let notch = |control: KnobControl, value: f64| control.wheel_step(value, 1.);
        assert_eq!(notch(KnobControl::GainLevel, 0.), 1.);
        assert_eq!(
            notch(KnobControl::PanPosition, 0.),
            crate::ui::editors::PAN_STEP
        );
        assert!(
            (notch(KnobControl::ToneFrequency, 440.) - 440. * 2f64.powf(1. / 12.)).abs() < 1e-9
        );
        assert!((notch(KnobControl::DelayTime, 250.) - 260.).abs() < 1e-12);
        assert!((notch(KnobControl::DelayMix, 0.5) - 0.525).abs() < 1e-12);
        assert_eq!(notch(KnobControl::CompressorThreshold, -18.), -17.);
        assert!((notch(KnobControl::CompressorRatio, 4.) - 4.4).abs() < 1e-12);
        assert_eq!(notch(KnobControl::GateThreshold, -40.), -39.);
        assert_eq!(notch(KnobControl::LimiterThreshold, -1.), 0.);
        // A fractional notch is that share of the step, so a fine-grained
        // wheel glides without changing the detent's physical amount.
        assert!((KnobControl::DelayMix.wheel_step(0.5, 0.25) - 0.50625).abs() < 1e-12);
    }

    /// `wheel_step` stays inside no range; `wheel` is the clamped card
    /// gesture. The inspector's gain domain reaches below the card's −60 dB
    /// floor, so it needs the raw step and clamps to its own range.
    #[test]
    fn the_physical_step_is_unclamped_so_each_surface_clamps_to_its_own_range() {
        assert!((KnobControl::DelayTime.wheel_step(1_999., 1.) - 2_009.).abs() < 1e-12);
        assert_eq!(KnobControl::DelayTime.wheel(1_999., 1.), 2_000.);
        assert_eq!(KnobControl::GainLevel.wheel_step(-72., 1.), -71.);
        assert_eq!(KnobControl::GainLevel.wheel(-60., -1.), -60.);
    }

    #[test]
    fn the_pan_knob_wheels_the_shared_stereo_step_and_stops_at_the_rails() {
        // The card's pan knob is a stereo-position control like the strip
        // balance track and the inspector dials: one notch is the shared
        // PAN_STEP, whatever was here before, and eighty notches cross the
        // −1..=1 span.
        let pan = KnobControl::PanPosition;
        assert_eq!(pan.spec().step, crate::ui::editors::PAN_STEP);
        assert!((pan.wheel(0., 1.) - crate::ui::editors::PAN_STEP).abs() < 1e-12);
        assert!((pan.wheel(0., -1.) + crate::ui::editors::PAN_STEP).abs() < 1e-12);
        let mut value = -1.;
        for _ in 0..80 {
            value = pan.wheel(value, 1.);
        }
        assert!((value - 1.).abs() < 1e-12, "80 notches ended at {value}");
        // The rails clamp, and the step back off a rail is one notch again.
        assert_eq!(pan.wheel(1., 1.), 1.);
        assert_eq!(pan.wheel(-1., -1.), -1.);
        assert!((pan.wheel(1., -1.) - (1. - crate::ui::editors::PAN_STEP)).abs() < 1e-12);
        // A trackpad's partial notch is that share of the step.
        assert!((pan.wheel(0., 0.5) - crate::ui::editors::PAN_STEP / 2.).abs() < 1e-12);
    }

    fn sample_state() -> GraphNodeState {
        use crate::service::{BuiltinState, CompressorState, MixerState};
        GraphNodeState {
            id: test_node_id(),
            label: "n".into(),
            gain: 1.,
            pan: 0.,
            mono: false,
            swap: false,
            mixer: MixerState::default(),
            compressor: CompressorState::default(),
            builtin: BuiltinState::None,
            source: None,
            output_endpoint_id: None,
            plugin: None,
            tint: None,
            media: None,
        }
    }

    fn test_node_id() -> NodeId {
        let mut graph = moiren_core::graph::LogicalGraph::new();
        graph
            .create_node(moiren_core::graph::NodeKind::Gain, 2)
            .unwrap()
    }
}
