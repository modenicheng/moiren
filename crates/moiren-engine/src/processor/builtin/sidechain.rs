//! Shared sidechain detector conditioning for the builtin dynamics
//! processors (design 27, S3a-3): detection-source selection, sidechain
//! HPF/LPF, the audition crossfade coefficient and the linked-detection
//! interpolation. One conditioner per kernel: compressor, gate/expander,
//! limiter and ducker — the same consumer list [`super::dynamics`]'s module
//! doc owns for the shared builtin support, so the two docs cannot drift.
//! Production routing truth stays in the processor kernels.

use super::dynamics::{resolve_bool, resolve_float, resolve_int, sanitize_sample_rate};
use super::eq::filter::{Coefficients, State};
use super::{EqBand, EqShape};
use crate::control::{ParamDomain, ParamSpec, ProcessParameters};
use crate::processor::ProcessorError;
use crate::processor::sidechain_map::adapt_frame;
use moiren_core::protocol::{ParamValue, ParameterId, ParameterKey, ProcessorId};

/// Detection source requested by the user (design 27, R-n: the realtime
/// parameter channel carries `ParamDomain::Int { min: 0, max: 2 }`, mapped by
/// [`SidechainSource::from_int`] / [`SidechainSource::to_int`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SidechainSource {
    /// No feed connected detects internally; connecting an external sidechain
    /// switches to it automatically.
    #[default]
    Auto,
    /// Force internal detection, ignoring a connected external sidechain.
    Internal,
    /// Force the external sidechain; without a connected feed the detector
    /// sees silence.
    External,
}

impl SidechainSource {
    /// Parameter-channel decoding. Out-of-domain integers fall back to `Auto`
    /// so a corrupt control value cannot force an unplanned source.
    pub(crate) fn from_int(value: i64) -> Self {
        match value {
            1 => Self::Internal,
            2 => Self::External,
            _ => Self::Auto,
        }
    }

    /// Parameter-channel encoding (0 = Auto, 1 = Internal, 2 = External).
    pub(crate) fn to_int(self) -> i64 {
        match self {
            Self::Auto => 0,
            Self::Internal => 1,
            Self::External => 2,
        }
    }
}

/// The detection source the engine actually observed for a frame, for
/// read-only UI display (requested → accepted → applied; never show this as
/// the request). The user's setting is [`SidechainSource`]; the two are
/// different facts — one is the request, this is the observation — and must
/// not be conflated. Published as typed payload on the dynamics kernels'
/// effective-source signal (design 27, S3a-7a), so it stays plain `Copy`
/// data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectiveSource {
    Internal,
    External,
    /// `External` was requested but the sidechain port is unconnected: the
    /// detector is seeing silence.
    ExternalSilent,
}

/// Frequency limits shared by the sidechain HPF and LPF. They match the EQ
/// band frequency domain, which the borrowed filter kernel clamps to anyway,
/// so a validated setting can never be silently re-tuned.
pub(crate) const FREQUENCY_RANGE: (f64, f64) = (20.0, 20_000.0);

/// User-facing sidechain conditioning settings. Defaults keep production
/// behaviour identical to the pre-sidechain kernels: internal detection, no
/// filtering, no audition, fully linked.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SidechainSettings {
    pub source: SidechainSource,
    /// Audition the sidechain signal after adaptation and filtering.
    pub audition: bool,
    pub hpf_enabled: bool,
    pub hpf_freq_hz: f64,
    pub lpf_enabled: bool,
    pub lpf_freq_hz: f64,
    /// 0 = per-channel independent detection, 1 = fully linked (default 1).
    pub stereo_link: f64,
}

impl Default for SidechainSettings {
    fn default() -> Self {
        Self {
            source: SidechainSource::Auto,
            audition: false,
            hpf_enabled: false,
            hpf_freq_hz: 80.0,
            lpf_enabled: false,
            lpf_freq_hz: 12_000.0,
            stereo_link: 1.0,
        }
    }
}

impl SidechainSettings {
    /// True when every field is finite and inside its definition domain, so
    /// the conditioner can run the values without further sanitization.
    pub fn valid(&self) -> bool {
        let (min, max) = FREQUENCY_RANGE;
        let in_range = |value: f64| value.is_finite() && (min..=max).contains(&value);
        in_range(self.hpf_freq_hz)
            && in_range(self.lpf_freq_hz)
            && self.stereo_link.is_finite()
            && (0.0..=1.0).contains(&self.stereo_link)
    }
}

/// dB-domain linked detection (R-o). `link >= 1.0` and `link <= 0.0` must
/// take the exact fast paths: the blend `link·max + (1−link)·own` degenerates
/// to `1·(−inf) + 0·(−inf)` / `0·(−inf) + 1·(−inf)` at the endpoints, which is
/// NaN in IEEE arithmetic, while the linked level at full link *is* −inf. An
/// infinite loudest-channel level dominates any partial link the same way
/// (`0.5·(+inf) + 0.5·(−inf)` is NaN), so the middle branch returns it
/// untouched and the function stays total.
pub(in crate::processor) fn linked_level_db(level_db: f64, level_db_max: f64, link: f64) -> f64 {
    if link.is_nan() {
        // Out-of-contract control value; behave unlinked instead of letting
        // NaN reach the detector gain math.
        return level_db;
    }
    if link >= 1.0 {
        return level_db_max;
    }
    if link <= 0.0 {
        return level_db;
    }
    if level_db_max.is_infinite() {
        return level_db_max;
    }
    link * level_db_max + (1.0 - link) * level_db
}

/// Linear-domain linked detection (R-o), the geometric counterpart of
/// [`linked_level_db`]. Input domain: peaks are non-negative finite values or
/// `+inf`. A zero channel stays silent under every partial link because
/// `0^positive` is defined as 0.0, never NaN, and other non-positive peaks
/// fold to silence. NaN peaks are outside the contract: the endpoint fast
/// paths propagate them verbatim by design — no silent sanitization that
/// would mask an upstream bug — while the middle path folds them to 0.0. NaN
/// link behaves unlinked, mirroring the dB form.
pub(in crate::processor) fn linked_amplitude(peak: f64, peak_max: f64, link: f64) -> f64 {
    if link.is_nan() {
        return peak;
    }
    if link >= 1.0 {
        return peak_max;
    }
    if link <= 0.0 {
        return peak;
    }
    // 0 < link < 1: the geometric blend `peak_max^link · peak^(1−link)`,
    // which equals `10^((link·db_max + (1−link)·db) / 20)` for positive peaks.
    // NaN comparisons are false, so non-finite peaks are rejected explicitly.
    if peak.is_nan() || peak_max.is_nan() || peak <= 0.0 || peak_max <= 0.0 {
        return 0.0;
    }
    peak_max.powf(link) * peak.powf(1.0 - link)
}

/// The block-constant conditioning request: the discrete schema only changes
/// at block boundaries, while the two filter frequencies and the stereo link
/// ride per-frame ramp samples beside it.
#[derive(Debug, Clone, Copy)]
pub(super) struct SidechainControls {
    pub(super) source: SidechainSource,
    pub(super) audition: bool,
    pub(super) hpf_enabled: bool,
    pub(super) lpf_enabled: bool,
}

/// The seven sidechain parameter ids of one dynamics kernel. The compressor,
/// gate and limiter lay them out consecutively; the ducker keeps its own
/// order (source last) and fills every field by name.
#[derive(Debug, Clone, Copy)]
pub(super) struct SidechainParamIds {
    pub(super) source: ParameterId,
    pub(super) audition: ParameterId,
    pub(super) hpf_enabled: ParameterId,
    pub(super) hpf_freq: ParameterId,
    pub(super) lpf_enabled: ParameterId,
    pub(super) lpf_freq: ParameterId,
    pub(super) link: ParameterId,
}

impl SidechainParamIds {
    /// The consecutive layout: source, audition, HPF switch/frequency, LPF
    /// switch/frequency, link.
    pub(super) const fn consecutive(first: ParameterId) -> Self {
        Self {
            source: first,
            audition: ParameterId(first.0 + 1),
            hpf_enabled: ParameterId(first.0 + 2),
            hpf_freq: ParameterId(first.0 + 3),
            lpf_enabled: ParameterId(first.0 + 4),
            lpf_freq: ParameterId(first.0 + 5),
            link: ParameterId(first.0 + 6),
        }
    }
}

/// The published schema of the seven shared sidechain parameters, starting at
/// `first_id` and laid out consecutively. Kernels keep their own core schema
/// and insert kernel-local switches (the gate's `DUCK`) around this block.
pub(super) fn sidechain_specs(
    id: ProcessorId,
    first_id: ParameterId,
    side: &SidechainSettings,
) -> [ParamSpec; 7] {
    let spec = |parameter, domain, initial| ParamSpec {
        key: ParameterKey {
            processor: id,
            parameter,
        },
        domain,
        initial,
    };
    let (freq_min, freq_max) = FREQUENCY_RANGE;
    let ids = SidechainParamIds::consecutive(first_id);
    [
        spec(
            ids.source,
            ParamDomain::Int { min: 0, max: 2 },
            ParamValue::Int(side.source.to_int()),
        ),
        spec(
            ids.audition,
            ParamDomain::Bool,
            ParamValue::Bool(side.audition),
        ),
        spec(
            ids.hpf_enabled,
            ParamDomain::Bool,
            ParamValue::Bool(side.hpf_enabled),
        ),
        spec(
            ids.hpf_freq,
            ParamDomain::Float {
                min: freq_min,
                max: freq_max,
            },
            ParamValue::Float(side.hpf_freq_hz),
        ),
        spec(
            ids.lpf_enabled,
            ParamDomain::Bool,
            ParamValue::Bool(side.lpf_enabled),
        ),
        spec(
            ids.lpf_freq,
            ParamDomain::Float {
                min: freq_min,
                max: freq_max,
            },
            ParamValue::Float(side.lpf_freq_hz),
        ),
        spec(
            ids.link,
            ParamDomain::Float { min: 0.0, max: 1.0 },
            ParamValue::Float(side.stereo_link),
        ),
    ]
}

/// Validate the discrete and Float domains of the shared sidechain schema.
/// Discrete shapes must match exactly; the Float domains must fit the same
/// supported ranges the parameter table publishes.
pub(super) fn validate_sidechain_schema(
    params: &ProcessParameters<'_>,
    ids: SidechainParamIds,
) -> Result<(), ProcessorError> {
    for (id, expected) in [
        (ids.source, ParamDomain::Int { min: 0, max: 2 }),
        (ids.audition, ParamDomain::Bool),
        (ids.hpf_enabled, ParamDomain::Bool),
        (ids.lpf_enabled, ParamDomain::Bool),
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
        (ids.hpf_freq, (freq_min, freq_max)),
        (ids.lpf_freq, (freq_min, freq_max)),
        (ids.link, (0.0, 1.0)),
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

/// Decode the block-constant sidechain controls after validation has
/// established their types. Missing or mistyped entries are caller bugs and
/// panic instead of silently falling back.
pub(super) fn decode_sidechain_controls(
    params: &ProcessParameters<'_>,
    ids: SidechainParamIds,
) -> SidechainControls {
    let source = match params
        .discrete(ids.source)
        .expect("validated sidechain source")
    {
        ParamValue::Int(value) => SidechainSource::from_int(value),
        _ => unreachable!("validated int parameter"),
    };
    let [audition, hpf_enabled, lpf_enabled] = [ids.audition, ids.hpf_enabled, ids.lpf_enabled]
        .map(
            |id| match params.discrete(id).expect("validated sidechain switch") {
                ParamValue::Bool(value) => value,
                _ => unreachable!("validated bool parameter"),
            },
        );
    SidechainControls {
        source,
        audition,
        hpf_enabled,
        lpf_enabled,
    }
}

/// Resolve the shared sidechain settings against recorded parameter intent.
/// Each field is keyed by its named id, never by declaration order.
pub(super) fn resolve_sidechain_settings(
    mut intent: impl FnMut(ParameterId, ParamValue) -> ParamValue,
    ids: SidechainParamIds,
    settings: SidechainSettings,
) -> SidechainSettings {
    SidechainSettings {
        source: SidechainSource::from_int(resolve_int(
            &mut intent,
            ids.source,
            settings.source.to_int(),
        )),
        audition: resolve_bool(&mut intent, ids.audition, settings.audition),
        hpf_enabled: resolve_bool(&mut intent, ids.hpf_enabled, settings.hpf_enabled),
        hpf_freq_hz: resolve_float(&mut intent, ids.hpf_freq, settings.hpf_freq_hz),
        lpf_enabled: resolve_bool(&mut intent, ids.lpf_enabled, settings.lpf_enabled),
        lpf_freq_hz: resolve_float(&mut intent, ids.lpf_freq, settings.lpf_freq_hz),
        stereo_link: resolve_float(&mut intent, ids.link, settings.stereo_link),
    }
}

/// Conditioning parameters for one frame. Frequencies are per-frame ramp
/// samples; the rest are constant within a block.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SidechainFrame {
    pub source: SidechainSource,
    pub audition: bool,
    pub hpf_enabled: bool,
    pub hpf_freq_hz: f64,
    pub lpf_enabled: bool,
    pub lpf_freq_hz: f64,
}

/// The conditioning result for one frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct DetectorFrame<'a> {
    pub source: EffectiveSource,
    /// This frame's detection signal, one sample per detection channel.
    /// Pass-through frames borrow the caller's slice (R-ac).
    pub samples: &'a [f64],
    /// Audition crossfade coefficient; exactly 0.0 when the target is off and
    /// the ramp is stationary. Callers must take the plain path whenever
    /// `m == 0.0` instead of mixing in `0.0 × detector`, avoiding signed-zero
    /// and NaN surprises.
    pub audition_mix: f64,
}

/// 5 ms linear audition crossfade (design 27, S3a-3).
const AUDITION_TIME_S: f64 = 0.005;

/// Detector front end: prepared on the control side for the detection width,
/// then driven once per frame without allocation or locking. Every heap
/// region (filter states, coefficient caches, the scratch buffer) is
/// allocated at prepare time; `frame` only writes the existing slots.
pub(crate) struct SidechainConditioner {
    channels: usize,
    sample_rate: f64,
    /// One EQ-kernel state bank per channel for each filter, kept separate so
    /// enabling one filter never disturbs the other's accumulated state.
    hpf_states: Vec<[State; 4]>,
    lpf_states: Vec<[State; 4]>,
    hpf_coefficients: Coefficients,
    lpf_coefficients: Coefficients,
    /// Coefficient cache keys: the last `(frequency, sample rate)` pair each
    /// filter was built for. A disabled filter keeps its stale key and simply
    /// rebuilds from it when re-enabled with the same values.
    hpf_key: Option<(f64, f64)>,
    lpf_key: Option<(f64, f64)>,
    /// Detection scratch buffer, `channels` wide. Adaptation, filtering and
    /// the silent feed all land here; pass-through never touches it.
    buffer: Vec<f64>,
    audition_mix: f64,
    audition_step: f64,
    /// The source the most recent `frame` observed (design 27, S3a-7a, R-cy).
    /// This field is the single memory of the selection rule — the kernels'
    /// per-block publication reads it back instead of re-deriving the match.
    /// Source selection is constant within a block, so one value per frame is
    /// one value per block.
    effective_source: EffectiveSource,
}

impl SidechainConditioner {
    pub(crate) fn new(channels: usize, sample_rate: f64) -> Self {
        let sample_rate = sanitize_sample_rate(sample_rate);
        Self {
            channels,
            sample_rate,
            hpf_states: vec![[State::default(); 4]; channels],
            lpf_states: vec![[State::default(); 4]; channels],
            hpf_coefficients: Coefficients::default(),
            lpf_coefficients: Coefficients::default(),
            hpf_key: None,
            lpf_key: None,
            buffer: vec![0.0; channels],
            audition_mix: 0.0,
            audition_step: 1.0 / (AUDITION_TIME_S * sample_rate),
            effective_source: EffectiveSource::Internal,
        }
    }

    pub(crate) fn channels(&self) -> usize {
        self.channels
    }

    /// The source the most recent [`SidechainConditioner::frame`] call
    /// observed. Before the first frame this is `Internal`, the conditioner's
    /// constructed state.
    pub(crate) fn effective_source(&self) -> EffectiveSource {
        self.effective_source
    }

    /// Control-side rate change. Filter state is deliberately not cleared:
    /// coefficients rebuild lazily because the cache keys carry the rate, and
    /// the accumulated detector state keeps ramp continuity across a
    /// compatible update.
    pub(crate) fn set_sample_rate(&mut self, sample_rate: f64) {
        self.sample_rate = sanitize_sample_rate(sample_rate);
        self.audition_step = 1.0 / (AUDITION_TIME_S * self.sample_rate);
    }

    /// Rebuilds the HPF coefficients when `(frequency, sample rate)` left the
    /// cached key. Returns whether a rebuild happened so tests can observe
    /// cache hits directly.
    pub(crate) fn refresh_hpf_coefficients(&mut self, freq_hz: f64) -> bool {
        let key = (freq_hz, self.sample_rate);
        if self.hpf_key == Some(key) {
            return false;
        }
        self.hpf_coefficients =
            Coefficients::new(cut_band(EqShape::LowCut, freq_hz), self.sample_rate);
        self.hpf_key = Some(key);
        true
    }

    /// See [`SidechainConditioner::refresh_hpf_coefficients`].
    pub(crate) fn refresh_lpf_coefficients(&mut self, freq_hz: f64) -> bool {
        let key = (freq_hz, self.sample_rate);
        if self.lpf_key == Some(key) {
            return false;
        }
        self.lpf_coefficients =
            Coefficients::new(cut_band(EqShape::HighCut, freq_hz), self.sample_rate);
        self.lpf_key = Some(key);
        true
    }

    /// One frame of conditioning (design 27, S3a-3):
    ///
    /// 1. select the effective source (`Auto` tracks the connected feed,
    ///    forced `External` without one detects silence),
    /// 2. adapt the external feed width via `sidechain_map::adapt_frame`
    ///    (the internal source is the main input untouched),
    /// 3. run HPF then LPF per channel when enabled; a disabled filter is a
    ///    bit-exact pass-through by construction, never a tuned approximation,
    /// 4. step the audition crossfade one linear increment toward its target,
    /// 5. hand back the detection signal, borrowing the caller's slice on the
    ///    pass-through paths (R-ac: internal unfiltered → `main`; equal-width
    ///    external unfiltered → `side`) so the default path stays copy-free
    ///    and bit-identical to the pre-sidechain kernel.
    ///
    /// Audition synthesis (`(1 − m)·normal + m·detector`) belongs to the
    /// processors; this type only provides `m`. Callers must take the plain
    /// path whenever `audition_mix == 0.0`.
    ///
    /// # Contract
    ///
    /// * `main` holds one sample per live main channel (`main.len() <=
    ///   self.channels()`); the compressor passes its real width, which
    ///   `validate_io` allows to sit below the prepared budget. A short
    ///   main keeps the surplus detection channels silent: the pass-through
    ///   paths borrow the slice back untouched at its own width, while the
    ///   buffered paths truncate a surplus and zero-pad a shortfall like
    ///   the scratch buffer everywhere else.
    /// * An unconnected sidechain port is `None`. `Some(&[])` means
    ///   "connected to an empty feed": it adapts to all-zero detection and —
    ///   unlike `ExternalSilent` — pushes that silence through the enabled
    ///   filters.
    /// * The borrow of the conditioner ends at the last use of the returned
    ///   frame. Extract the scalars (`audition_mix`) and copy `samples` into
    ///   caller-owned storage before calling any `&mut self` method on the
    ///   conditioner, or the live frame keeps it exclusively borrowed
    ///   (E0499/E0502).
    pub(crate) fn frame<'a>(
        &'a mut self,
        main: &'a [f64],
        side: Option<&'a [f64]>,
        params: SidechainFrame,
    ) -> DetectorFrame<'a> {
        let (source, external) = match params.source {
            SidechainSource::Internal => (EffectiveSource::Internal, None),
            SidechainSource::Auto => match side {
                Some(feed) => (EffectiveSource::External, Some(feed)),
                None => (EffectiveSource::Internal, None),
            },
            SidechainSource::External => match side {
                Some(feed) => (EffectiveSource::External, Some(feed)),
                None => (EffectiveSource::ExternalSilent, None),
            },
        };
        // R-cy: remember the observation before the detection path borrows the
        // conditioner, so the kernel's block-end publish reads it for free.
        self.effective_source = source;
        // The audition ramp runs before the detection path so the shared
        // `samples` borrow can live for the rest of the call.
        let target = if params.audition { 1.0 } else { 0.0 };
        if self.audition_mix < target {
            self.audition_mix = (self.audition_mix + self.audition_step).min(target);
        } else if self.audition_mix > target {
            self.audition_mix = (self.audition_mix - self.audition_step).max(target);
        }
        let filtering = params.hpf_enabled || params.lpf_enabled;
        let samples: &[f64] = match (source, external) {
            // A forced-external miss detects silence and must not push the
            // filters; the buffer is zeroed and filter state stays untouched.
            (EffectiveSource::ExternalSilent, _) => {
                self.buffer[..self.channels].fill(0.0);
                &self.buffer[..self.channels]
            }
            (EffectiveSource::Internal, _) => {
                if filtering {
                    self.load(main);
                    self.apply_filters(&params);
                    &self.buffer[..self.channels]
                } else {
                    // R-ac: the detection signal is the untouched main input.
                    main
                }
            }
            (EffectiveSource::External, Some(feed)) => {
                if feed.len() != self.channels {
                    adapt_frame(feed, &mut self.buffer[..self.channels]);
                    if filtering {
                        self.apply_filters(&params);
                    }
                    &self.buffer[..self.channels]
                } else if filtering {
                    self.load(feed);
                    self.apply_filters(&params);
                    &self.buffer[..self.channels]
                } else {
                    // R-ac: equal-width external feed, no filtering.
                    feed
                }
            }
            // `External` without a connected feed selected `ExternalSilent`.
            (EffectiveSource::External, None) => unreachable!("external source without a feed"),
        };
        DetectorFrame {
            source,
            samples,
            audition_mix: self.audition_mix,
        }
    }

    /// Copies a feed into the scratch buffer for filtering. The width follows
    /// [`SidechainConditioner::frame`]'s contract (`<= channels`); the copy
    /// stays total by truncating a surplus and zero-padding a shortfall,
    /// mirroring the `adapt_frame` kernel's totality.
    fn load(&mut self, feed: &[f64]) {
        let shared = feed.len().min(self.channels);
        self.buffer[..shared].copy_from_slice(&feed[..shared]);
        self.buffer[shared..].fill(0.0);
    }

    /// Runs the enabled filters over the scratch buffer, HPF first, one
    /// sample at a time per channel. Disabled filters never touch the buffer
    /// or their states, which is what keeps their path bit-exact; a
    /// re-enabled filter resumes from the state frozen while it was off, so
    /// each switch costs one bounded transient, the same as any bypass
    /// scheme.
    fn apply_filters(&mut self, params: &SidechainFrame) {
        if params.hpf_enabled {
            self.refresh_hpf_coefficients(params.hpf_freq_hz);
            for (state, sample) in self.hpf_states.iter_mut().zip(self.buffer.iter_mut()) {
                *sample = self.hpf_coefficients.process(state, *sample);
            }
        }
        if params.lpf_enabled {
            self.refresh_lpf_coefficients(params.lpf_freq_hz);
            for (state, sample) in self.lpf_states.iter_mut().zip(self.buffer.iter_mut()) {
                *sample = self.lpf_coefficients.process(state, *sample);
            }
        }
    }
}

/// The sidechain filters ride the EQ kernel's 12 dB/oct Butterworth cut
/// shapes; `Coefficients::new` clamps frequency and rate into the EQ domain,
/// so ramp samples that graze the limits stay defined.
fn cut_band(shape: EqShape, freq_hz: f64) -> EqBand {
    EqBand {
        shape,
        frequency_hz: freq_hz,
        ..EqBand::default()
    }
}
