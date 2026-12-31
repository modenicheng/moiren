//! Shared support for the fixed-schema float builtin kernels. The consumer
//! list is: compressor, gate/expander (the expander wraps the gate's
//! detector), limiter and ducker, which use the full helper set, plus EQ,
//! which uses only the schema/IO helpers. Every helper is a pure computation
//! with no allocation or locking, so each is equally safe on the control and
//! render sides. [`super::sidechain`] serves the same dynamics kernels and
//! links here instead of keeping its own consumer list.
use super::super::ProcessorError;
use super::MAX_CHANNELS;
use crate::{
    buffer::PreparedIo,
    control::{FloatRamp, ParamDomain, ParamSpec, ProcessParameters},
};
use moiren_core::protocol::{ParamValue, ParameterId, ParameterKey, ProcessorId};

use super::sidechain::{EffectiveSource, SidechainConditioner, SidechainControls, SidechainFrame};
use crate::buffer::{AudioBlock, FrameIo};
use crate::sample::ProcessingSample;
use moiren_signal::{ErasedBinding, LatestValue, PreparedPublisher, PublisherHandle};

/// The paired observation topics of a signal-publishing dynamics kernel
/// (design 27, S3a-7a): the detector's gain-reduction reading and the
/// effective detection source the engine observed. Preparation hands both
/// over together, so a bound kernel publishes both or neither — there is no
/// effective-source-only shape. Prepared off RT.
pub struct DynamicsPublishers {
    pub reduction: PreparedPublisher<LatestValue<f32>>,
    pub effective_source: PreparedPublisher<LatestValue<EffectiveSource>>,
}

/// A single instant on the detector's wet transfer, not a measurement of
/// the mixed main output. Both coordinates belong to the same channel and
/// sample, including the trims in effect at that sample. Silence has no dot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DynamicsPoint {
    /// Conditioned, linked detector level before input trim, in dBFS.
    pub input_db: f32,
    /// Positive attenuation at the selected instant, not the block-end meter.
    pub reduction_db: f32,
    /// Input, makeup and output trims on the wet path, in dB.
    pub trim_db: f32,
    pub source: EffectiveSource,
}

pub(crate) type PointPublisher = PreparedPublisher<LatestValue<Option<DynamicsPoint>>>;

/// Keep the strongest detector sample in the block, breaking ties in favour
/// of the latest envelope. Compare in the kernel's native domain; no extra
/// logarithms in the sample loop. Gate/expander track the envelope that
/// actually drives their threshold, not the unconditioned input peak.
#[derive(Default, Debug)]
pub(super) struct BlockPoint {
    peak: Option<(f64, f64, f64, f64)>,
}

impl BlockPoint {
    pub(super) fn observe(&mut self, level: f64, attenuation: f64, input: f64, post: f64) {
        if self.peak.is_none_or(|last| level >= last.0) {
            self.peak = Some((level, attenuation, input, post));
        }
    }

    fn finish(&self, domain: PointDomain, source: EffectiveSource) -> Option<DynamicsPoint> {
        let (level, attenuation, input, post) = self.peak?;
        if source == EffectiveSource::ExternalSilent {
            return None;
        }
        let level_db = match domain {
            PointDomain::Compressor => level,
            _ => 20. * level.log10(),
        };
        let reduction = match domain {
            PointDomain::Gain => -20. * attenuation.log10(),
            _ => attenuation,
        };
        let point = DynamicsPoint {
            input_db: (level_db - input) as f32,
            reduction_db: reduction.max(0.) as f32,
            trim_db: (input + post) as f32,
            source,
        };
        (point.input_db.is_finite()
            && reduction.is_finite()
            && point.reduction_db.is_finite()
            && point.trim_db.is_finite())
        .then_some(point)
    }
}

pub(super) enum PointDomain {
    /// Level and attenuation in dB.
    Compressor,
    /// Detector amplitude and applied linear gain.
    Gain,
    /// Sidechain amplitude and attenuation in dB.
    Ducker,
}

/// Bindings preserve the existing reduction/source/optional Ducker peak
/// order. Managed kernels append the independent point during preparation,
/// never allocating on the publish path.
pub(super) struct DynamicsSignals {
    reduction: Option<PublisherHandle<LatestValue<f32>>>,
    effective_source: Option<PublisherHandle<LatestValue<EffectiveSource>>>,
    point: Option<PublisherHandle<LatestValue<Option<DynamicsPoint>>>>,
    block: Option<BlockPoint>,
    bindings: Box<[ErasedBinding]>,
}

impl std::fmt::Debug for DynamicsSignals {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DynamicsSignals").finish_non_exhaustive()
    }
}

impl DynamicsSignals {
    pub(super) fn new(publishers: DynamicsPublishers) -> Self {
        Self {
            reduction: Some(publishers.reduction.handle()),
            effective_source: Some(publishers.effective_source.handle()),
            point: None,
            block: None,
            bindings: Box::new([
                publishers.reduction.erase(),
                publishers.effective_source.erase(),
            ]),
        }
    }

    /// Only Ducker adds a third, independently subscribed detector peak.
    pub(super) fn with_detector_level(
        publishers: DynamicsPublishers,
        detector: PreparedPublisher<LatestValue<f32>>,
    ) -> Self {
        Self {
            reduction: Some(publishers.reduction.handle()),
            effective_source: Some(publishers.effective_source.handle()),
            point: None,
            block: None,
            bindings: Box::new([
                publishers.reduction.erase(),
                publishers.effective_source.erase(),
                detector.erase(),
            ]),
        }
    }

    /// The single-publisher shape of the pre-existing `with_signal` entries:
    /// gain reduction only, no effective-source topic. The host's preparation
    /// pairs both topics; this shape remains for the public reduction-only
    /// entry (`bind_compressor_with_signal`, used by examples and tests) and
    /// the processor-level tests.
    pub(super) fn reduction_only(publisher: PreparedPublisher<LatestValue<f32>>) -> Self {
        Self {
            reduction: Some(publisher.handle()),
            effective_source: None,
            point: None,
            block: None,
            bindings: Box::new([publisher.erase()]),
        }
    }

    pub(super) fn attach_point(signal: &mut Option<Self>, publisher: Option<PointPublisher>) {
        if let Some(publisher) = publisher {
            let state = signal.as_mut().expect("managed dynamics publishers");
            state.point = Some(publisher.handle());
            let mut bindings = std::mem::take(&mut state.bindings).into_vec();
            bindings.push(publisher.erase());
            state.bindings = bindings.into_boxed_slice();
        }
    }

    pub(super) fn begin_point(
        signal: &mut Option<Self>,
        signals: &mut crate::signal::ProcessSignals<'_>,
    ) {
        if let Some(state) = signal {
            state.block = state
                .point
                .as_ref()
                .is_some_and(|publisher| signals.demand(publisher).is_ok_and(|d| d.active))
                .then(BlockPoint::default);
        }
    }

    pub(super) fn block(&mut self) -> Option<&mut BlockPoint> {
        self.block.as_mut()
    }

    pub(super) fn publish_point(
        &self,
        signals: &mut crate::signal::ProcessSignals<'_>,
        domain: PointDomain,
        source: EffectiveSource,
    ) {
        if let (Some(publisher), Some(block)) = (&self.point, &self.block) {
            let _ = signals.publish(publisher, block.finish(domain, source));
        }
    }

    pub(super) fn bindings(signal: &Option<Self>) -> &[ErasedBinding] {
        signal.as_ref().map_or(&[], |signal| &signal.bindings)
    }

    /// Publishes the reduction reading when its topic has a subscriber; the
    /// reading closure runs only then. `signals` is borrowed so one block
    /// scope serves both publish methods of a paired kernel.
    pub(super) fn publish_reduction(
        &self,
        signals: &mut crate::signal::ProcessSignals<'_>,
        reading_db: impl FnOnce() -> f32,
    ) {
        if let Some(publisher) = &self.reduction
            && signals.demand(publisher).is_ok_and(|demand| demand.active)
        {
            let _ = signals.publish(publisher, reading_db());
        }
    }

    /// Publishes the observed effective source when its topic has a
    /// subscriber. The source is the conditioner's already-computed
    /// observation, so this carries no publishing-specific computation.
    pub(super) fn publish_effective_source(
        &self,
        signals: &mut crate::signal::ProcessSignals<'_>,
        source: EffectiveSource,
    ) {
        if let Some(publisher) = &self.effective_source
            && signals.demand(publisher).is_ok_and(|demand| demand.active)
        {
            let _ = signals.publish(publisher, source);
        }
    }
}

/// dB to linear amplitude for the linked detectors and gain stages.
pub(crate) fn db_to_gain(db: f64) -> f64 {
    if db == 0.0 {
        1.0
    } else {
        10.0_f64.powf(db / 20.0)
    }
}

/// Non-finite and subnormal guard for persistent DSP filter/envelope state.
/// `-600 dBFS` (`1e-30`) sits far below any audible or `f32`-representable
/// floor, so decaying tails snap cleanly to zero without altering real audio.
pub(crate) const DENORMAL_FLOOR: f64 = 1e-30;

#[inline]
pub(crate) fn sanitize_sample(value: f64) -> f64 {
    if value.is_finite() { value } else { 0.0 }
}

#[inline]
pub(crate) fn sanitize_state(value: f64) -> f64 {
    if value.is_finite() && value.abs() >= DENORMAL_FLOOR {
        value
    } else {
        0.0
    }
}

/// Shared scratch and signal state borrowed by [`process_linked_frames`]
/// (audit 05-k3). Disjoint fields let callers mutate their own envelope slice
/// and link flag inside the detection closure without extra indirection.
pub(super) struct LinkedScratch<'a> {
    pub(super) conditioner: &'a mut SidechainConditioner,
    pub(super) main_frame: &'a mut [f64],
    pub(super) side_frame: &'a mut [f64],
    pub(super) gains: &'a mut [f64],
    pub(super) signal: &'a mut Option<DynamicsSignals>,
}

/// Shared pre-/post-detection frame loop for the linked sidechain dynamics
/// kernels (`Compressor`, `Gate`/`Expander`, `Limiter`; audit 05-k3). Every
/// read is sanitized against non-finite samples before entering the
/// conditioner or detector; `detect` computes per-channel gains and optionally
/// returns a pre-gain scale (e.g. the limiter's input gain) to preserve exact
/// multiplication order without adding an extra multiply for unity kernels.
/// Zero allocation and zero locking.
#[allow(clippy::too_many_arguments)]
pub(super) fn process_linked_frames<S, Io, const N: usize, B>(
    scratch: LinkedScratch<'_>,
    io: &mut Io,
    feed: Option<AudioBlock<'_, S>>,
    ramps: [FloatRamp; N],
    side_ramps: [FloatRamp; 3],
    controls: SidechainControls,
    sample_rate: f64,
    build_block: impl Fn([f64; N], [f64; 3], f64) -> B,
    side_freqs: impl Fn(&B) -> (f64, f64),
    mut detect: impl FnMut(&B, &[f64], &mut [f64], Option<&mut BlockPoint>) -> Option<f64>,
) where
    S: ProcessingSample,
    Io: FrameIo<S>,
    B: Copy,
{
    let sample_rate = sanitize_sample_rate(sample_rate);
    scratch.conditioner.set_sample_rate(sample_rate);
    let mut point = scratch.signal.as_mut().and_then(DynamicsSignals::block);
    let channels = io.channel_count();
    let hoisted = match (
        constant_ramp_values(&ramps),
        constant_ramp_values(&side_ramps),
    ) {
        (Some(values), Some(side)) => Some(build_block(values, side, sample_rate)),
        _ => None,
    };
    for frame in 0..io.frames() {
        // Complete detection before overwriting any linked channel.
        for (channel, slot) in scratch.main_frame.iter_mut().enumerate().take(channels) {
            *slot = sanitize_sample(io.read(channel, frame));
        }
        let feed_width = feed.as_ref().map_or(0, |feed| feed.channel_count());
        if let Some(feed) = feed.as_ref() {
            for (channel, slot) in scratch.side_frame.iter_mut().enumerate().take(feed_width) {
                *slot = sanitize_sample(feed.channel(channel)[frame].to_f64());
            }
        }
        let block = match hoisted {
            Some(block) => block,
            None => {
                let values = ramps.map(|ramp| ramp.sample(frame));
                let side = side_ramps.map(|ramp| ramp.sample(frame));
                build_block(values, side, sample_rate)
            }
        };
        let (hpf_freq_hz, lpf_freq_hz) = side_freqs(&block);
        let sc = scratch.conditioner.frame(
            &scratch.main_frame[..channels],
            (feed_width > 0).then(|| &scratch.side_frame[..feed_width]),
            SidechainFrame {
                source: controls.source,
                audition: controls.audition,
                hpf_enabled: controls.hpf_enabled,
                hpf_freq_hz,
                lpf_enabled: controls.lpf_enabled,
                lpf_freq_hz,
            },
        );
        let pre_scale = detect(
            &block,
            sc.samples,
            &mut scratch.gains[..channels],
            point.as_deref_mut(),
        );
        for channel in 0..channels {
            let out = match pre_scale {
                Some(scale) => scratch.main_frame[channel] * scale * scratch.gains[channel],
                None => scratch.main_frame[channel] * scratch.gains[channel],
            };
            // Audition blends the conditioned detection signal in; the plain
            // path must not add a single multiplication (R-af).
            let out = if sc.audition_mix > 0.0 {
                (1.0 - sc.audition_mix) * out + sc.audition_mix * sc.samples[channel]
            } else {
                out
            };
            io.write(channel, frame, S::from_f64(sanitize_sample(out)));
        }
    }
}

/// Guard against non-finite or non-positive rates reaching the DSP kernels;
/// the fallback keeps smoothing and filter math defined.
pub(crate) fn sanitize_sample_rate(sample_rate: f64) -> f64 {
    if sample_rate.is_finite() && sample_rate > 0.0 {
        sample_rate
    } else {
        48_000.0
    }
}

/// One-pole step from `current` toward `target` with time constant `ms`,
/// applying the fraction [`smooth_coefficient`] formed for that constant.
///
/// The coefficient is formed with `exp_m1` because `1 - exp(-x)` suffers
/// catastrophic cancellation for small `x`: the subtraction discards the low
/// bits of `exp`, so slow ramps lose precision and freeze entirely once
/// `exp(-x)` rounds to `1.0`. `-exp_m1(-x)` keeps full relative accuracy for
/// every representable smoothing constant.
pub(crate) fn smooth_step(current: f64, target: f64, ms: f64, coefficient: f64) -> f64 {
    if ms == 0.0 {
        target
    } else {
        current + (target - current) * coefficient
    }
}

/// The per-sample fraction [`smooth_step`] advances by for `ms` at
/// `sample_rate`. Forming it once per block for completed ramps (audit
/// 05-k1) takes the `exp_m1` out of the sample loop; the value is identical
/// to the fraction the kernels' per-sample paths formed before.
pub(crate) fn smooth_coefficient(ms: f64, sample_rate: f64) -> f64 {
    -(-1000.0 / (ms * sample_rate)).exp_m1()
}

/// Block-level hoist of completed ramps (audit 05-k1): `FloatRamp::sample`
/// returns the bare target once a ramp completes, so when every ramp in the
/// block has finished, the targets collected here are bit-identical to the
/// per-frame samples the kernel would take. One still-active ramp yields
/// `None` and the kernel keeps its per-frame path.
pub(crate) fn constant_ramp_values<const N: usize>(ramps: &[FloatRamp; N]) -> Option<[f64; N]> {
    let mut values = [0.0; N];
    ramps
        .iter()
        .zip(values.iter_mut())
        .all(|(ramp, slot)| match ramp.constant_value() {
            Some(value) => {
                *slot = value;
                true
            }
            None => false,
        })
        .then_some(values)
}

/// One float parameter's effective value: recorded intent over the settings
/// fallback. A type mismatch is unreachable — project validation only records
/// values the kernels' own float domains accept.
pub(crate) fn resolve_float(
    intent: &mut impl FnMut(ParameterId, ParamValue) -> ParamValue,
    parameter: ParameterId,
    fallback: f64,
) -> f64 {
    match intent(parameter, ParamValue::Float(fallback)) {
        ParamValue::Float(value) => value,
        _ => unreachable!("validated float parameter"),
    }
}

/// The Int counterpart of [`resolve_float`] for the discrete sidechain
/// schemas (the detection source). Out-of-domain integers decode through the
/// kernel's own mapping, so this stays total like its float sibling.
pub(crate) fn resolve_int(
    intent: &mut impl FnMut(ParameterId, ParamValue) -> ParamValue,
    parameter: ParameterId,
    fallback: i64,
) -> i64 {
    match intent(parameter, ParamValue::Int(fallback)) {
        ParamValue::Int(value) => value,
        _ => unreachable!("validated int parameter"),
    }
}

/// The Bool counterpart of [`resolve_float`] for the sidechain switches
/// (audition, HPF/LPF enables).
pub(crate) fn resolve_bool(
    intent: &mut impl FnMut(ParameterId, ParamValue) -> ParamValue,
    parameter: ParameterId,
    fallback: bool,
) -> bool {
    match intent(parameter, ParamValue::Bool(fallback)) {
        ParamValue::Bool(value) => value,
        _ => unreachable!("validated bool parameter"),
    }
}

/// Positional float parameter table: parameter `i` pairs `DOMAINS[i]` with
/// `values[i]`, which is the layout every fixed-schema kernel publishes.
pub(crate) fn float_specs<const N: usize>(
    id: ProcessorId,
    domains: &[(f64, f64); N],
    values: [f64; N],
) -> [ParamSpec; N] {
    std::array::from_fn(|index| {
        let (min, max) = domains[index];
        ParamSpec {
            key: ParameterKey {
                processor: id,
                parameter: ParameterId(index as u32),
            },
            domain: ParamDomain::Float { min, max },
            initial: ParamValue::Float(values[index]),
        }
    })
}

/// Each parameter must be a Float domain that fits inside the kernel's
/// supported range, so runtime ramps can never leave the DSP contract.
pub(crate) fn validate_float_domains(
    params: &ProcessParameters<'_>,
    domains: &[(f64, f64)],
) -> Result<(), ProcessorError> {
    for (index, &(supported_min, supported_max)) in domains.iter().enumerate() {
        match params.domain(ParameterId(index as u32)) {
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

/// IO contract of the linked mono-width EQ kernel: one input and one output
/// of the same nonzero width within the fixed built-in channel budget. The
/// dynamics kernels take the feed-aware `validate_sidechain_io` below.
pub(crate) fn validate_linked_io(io: &PreparedIo) -> Result<(), ProcessorError> {
    let channels = io.input_channels(0).ok_or(ProcessorError::InvalidIo)?;
    if io.input_count() != 1
        || io.output_count() != 1
        || io.output_channels(0) != Some(channels)
        || channels == 0
        || channels > MAX_CHANNELS
    {
        return Err(ProcessorError::InvalidIo);
    }
    Ok(())
}

/// IO contract of the linked kernels with an optional sidechain feed
/// (design 27, R-ag): port 0 is the equal-width, nonzero main input/output
/// inside the built-in channel budget, at most one extra input (the feed)
/// may exist, and a present port 1 keeps its own width in
/// `1..=MAX_CHANNELS`. The feed width is deliberately free relative to the
/// main width — the conditioner adapts it. This shared helper does not know
/// a kernel's prepared channel budget; kernels cap the main width against it
/// themselves (see `Compressor::validate_io`).
pub(crate) fn validate_sidechain_io(io: &PreparedIo) -> Result<(), ProcessorError> {
    let channels = io.input_channels(0).ok_or(ProcessorError::InvalidIo)?;
    // An absent port 1 under two input ports is a numbering gap, treated
    // like the zero-width feed it cannot be distinguished from here.
    let feed_ok =
        |width: Option<usize>| width.is_some_and(|width| (1..=MAX_CHANNELS).contains(&width));
    if io.output_count() != 1
        || io.output_channels(0) != Some(channels)
        || channels == 0
        || channels > MAX_CHANNELS
        || io.input_count() > 2
        || (io.input_count() == 2 && !feed_ok(io.input_channels(1)))
    {
        return Err(ProcessorError::InvalidIo);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Across the typical smoothing constants the two coefficient forms agree:
    /// `-exp_m1(-x)` and `1 - exp(-x)` compute the same one-pole fraction.
    #[test]
    fn exp_m1_coefficient_equals_one_minus_exp_for_typical_time_constants() {
        for &ms in &[0.01, 0.1, 1.0, 10.0, 100.0, 1_000.0, 5_000.0] {
            for &sr in &[1_000.0, 48_000.0, 192_000.0] {
                let x = 1000.0_f64 / (ms * sr);
                let legacy = 1.0 - (-x).exp();
                let unified = -(-x).exp_m1();
                assert!(
                    (legacy - unified).abs() <= 1e-15,
                    "{legacy} != {unified} for {ms} ms at {sr} Hz"
                );
            }
        }
    }

    /// Beyond ~2^53 samples of time constant the subtracted form rounds the
    /// coefficient to exactly zero and the ramp freezes; `exp_m1` keeps every
    /// step representable. This is the drift the unified form fixes.
    #[test]
    fn exp_m1_coefficient_preserves_steps_the_subtraction_rounds_away() {
        let x = 2.0_f64.powi(-60);
        // Miri perturbs transcendental results; only native libm can demonstrate
        // this exact rounding boundary. Both still check the stable coefficient.
        #[cfg(not(miri))]
        assert_eq!(1.0 - (-x).exp(), 0.0);
        assert!((-(-x).exp_m1() - x).abs() <= x * 8.0 * f64::EPSILON);
    }

    /// A slow ramp must track the exact geometric decay `1 - exp(-steps/samples)`
    /// instead of drifting as the per-step coefficient loses digits.
    #[test]
    fn slow_ramps_stay_on_the_geometric_decay() {
        let ms = 5_000.0;
        let sr = 192_000.0;
        let samples = ms * sr / 1_000.0;
        let steps = 240_000_u64;
        let mut current = 0.0;
        for _ in 0..steps {
            current = smooth_step(current, 1.0, ms, smooth_coefficient(ms, sr));
        }
        let expected = -(-(steps as f64) / samples).exp_m1();
        assert!((current - expected).abs() <= expected * 1e-9);
    }

    #[test]
    fn sanitize_and_unity_db_helpers_handle_non_finite_and_denormal_values() {
        assert_eq!(db_to_gain(0.0), 1.0);
        assert_eq!(db_to_gain(-0.0), 1.0);
        assert_eq!(sanitize_sample(f64::NAN), 0.0);
        assert_eq!(sanitize_sample(f64::INFINITY), 0.0);
        assert_eq!(sanitize_sample(f64::NEG_INFINITY), 0.0);
        assert_eq!(sanitize_sample(0.25), 0.25);
        assert_eq!(sanitize_state(f64::NAN), 0.0);
        assert_eq!(sanitize_state(1e-35), 0.0);
        assert_eq!(sanitize_state(-1e-35), 0.0);
        assert_eq!(sanitize_state(1e-20), 1e-20);
    }
}
