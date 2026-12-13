use super::super::{ProcessContext, ProcessorError, RtProcessor};
use super::MAX_CHANNELS;
use super::dynamics::{
    DynamicsPublishers, DynamicsSignals, PointDomain, PointPublisher, db_to_gain, float_specs,
    resolve_bool, resolve_float, resolve_int, sanitize_sample_rate, smooth, validate_float_domains,
    validate_sidechain_io,
};
use super::sidechain::{
    FREQUENCY_RANGE, SidechainConditioner, SidechainControls, SidechainFrame, SidechainSettings,
    SidechainSource, linked_amplitude,
};
use super::{Compressor, Expander};
use crate::{
    buffer::{AudioBlock, FrameIo, PreparedIo, ProcessIo},
    control::{FloatRamp, ParamDomain, ParamSpec, ProcessParameters},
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

/// One detection channel's gate state (design 27, R-ae). Linked frames
/// advance only slot 0 and write its gain to every channel; unlinked frames
/// advance one envelope per detection channel. The same slots carry the hard
/// gate and the expander/duck paths (R-cu dispatches per frame), so switching
/// paths mid-run hands over envelope, gain, hold and open state untouched.
#[derive(Debug, Clone, Copy, PartialEq)]
struct GateEnvelope {
    envelope: f64,
    gain: f64,
    hold_elapsed_frames: u64,
    open: bool,
    initialized: bool,
}

impl GateEnvelope {
    /// Every channel starts silent and open-gained, so the slots start
    /// identical and the first unlinked frame needs no seed copy.
    const IDLE: Self = Self {
        envelope: 0.0,
        gain: 1.0,
        hold_elapsed_frames: 0,
        open: false,
        initialized: false,
    };
}

/// The gate's block-constant request: the shared conditioning controls plus
/// the duck switch that re-weights [`Gate::frame_gain`]'s per-frame dispatch
/// (a Bool reads once per block, like the other discrete schema entries).
#[derive(Debug, Clone, Copy)]
struct GateControls {
    sidechain: SidechainControls,
    downward: bool,
    duck: bool,
}

/// Peak gate with a downward-expander slope and a duck (invert) mode, whose
/// detector runs through the shared sidechain conditioner (design 27,
/// S3a-5b/5c). Persistent state occupies fixed storage allocated at
/// construction — one gate envelope per budget channel, plus the
/// `MAX_CHANNELS` sidechain scratch (2 KB) since a feed's width is free until
/// a plan binds port 1. Construction fixes the main-IO channel budget that
/// [`Gate::validate_io`] enforces.
pub struct Gate {
    envelopes: Box<[GateEnvelope]>,
    conditioner: SidechainConditioner,
    main_frame: Box<[f64]>,
    side_frame: Box<[f64]>,
    gains: Box<[f64]>,
    was_linked: bool,
    signal: Option<DynamicsSignals>,
}

impl std::fmt::Debug for Gate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The conditioner's internals stay module-private; its detection
        // width is the observable part. The scratch buffers and the signal
        // publisher are omitted.
        f.debug_struct("Gate")
            .field("envelopes", &self.envelopes)
            .field("conditioner_channels", &self.conditioner.channels())
            .field("was_linked", &self.was_linked)
            .finish_non_exhaustive()
    }
}

impl Gate {
    pub(crate) fn with_point(mut self, publisher: Option<PointPublisher>) -> Self {
        DynamicsSignals::attach_point(&mut self.signal, publisher);
        self
    }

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
            envelopes: vec![GateEnvelope::IDLE; channels].into_boxed_slice(),
            // No rate is known at construction; the conditioner sanitizes and
            // the first block delivers the real one before it conditions a
            // frame. Every heap region below is allocated exactly here, so
            // `process` never allocates.
            conditioner: SidechainConditioner::new(channels, 0.0),
            main_frame: vec![0.0; channels].into_boxed_slice(),
            // The feed width is unknown until a plan binds port 1, so the
            // detection scratch is reserved at the built-in channel ceiling.
            side_frame: vec![0.0; MAX_CHANNELS].into_boxed_slice(),
            gains: vec![0.0; channels].into_boxed_slice(),
            // The slots start identical, which is the linked state.
            was_linked: true,
            signal: None,
        }
    }

    /// Prepares optional publication of the detector's positive dB attenuation.
    /// The gain reduction is the only published topic; the effective source
    /// stays absent (design 27, S3a-7a, R-cx: the existing entry's semantics
    /// are frozen).
    pub(crate) fn with_signal(
        channels: usize,
        publisher: PreparedPublisher<LatestValue<f32>>,
    ) -> Self {
        Self {
            signal: Some(DynamicsSignals::reduction_only(publisher)),
            ..Self::new(channels)
        }
    }

    /// Prepares paired publication of the gain reduction and the effective
    /// detection source the conditioner observes (design 27, S3a-7a). Both
    /// topics are bound together, so this kernel publishes both or neither.
    pub(crate) fn with_signals(channels: usize, publishers: DynamicsPublishers) -> Self {
        Self {
            signal: Some(DynamicsSignals::new(publishers)),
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
    /// kernel and its table cannot drift apart. The signal-publishing variants
    /// (`with_signal` / `with_signals`) replace only the kernel, never this
    /// schema.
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

    /// Advances one channel's hard-gate state toward the frame's `peak` and
    /// returns the frame's gain. Body moved verbatim from the pre-sidechain
    /// `process_frame`; only the state moved from `self` into the passed
    /// envelope, whose per-channel slots the unlinked path advances (R-ae).
    fn envelope_gain(envelope: &mut GateEnvelope, peak: f64, values: [f64; 5], sr: f64) -> f64 {
        let [threshold_db, attack_ms, release_ms, hold_ms, range_db] = values;
        let sample_rate = sanitize_sample_rate(sr);
        if !envelope.initialized {
            envelope.gain = db_to_gain(range_db);
            envelope.initialized = true;
        }
        if peak >= envelope.envelope {
            envelope.envelope = smooth(envelope.envelope, peak, attack_ms, sample_rate);
        } else {
            envelope.envelope = smooth(envelope.envelope, peak, release_ms, sample_rate);
        }
        let threshold = db_to_gain(threshold_db);
        if envelope.envelope >= threshold {
            envelope.open = true;
            envelope.hold_elapsed_frames = 0;
        } else if envelope.open {
            let hold_frames = (hold_ms * sample_rate / 1_000.0).ceil() as u64;
            if envelope.hold_elapsed_frames < hold_frames {
                envelope.hold_elapsed_frames = envelope.hold_elapsed_frames.saturating_add(1);
            } else {
                envelope.open = false;
            }
        }
        let target = if envelope.open {
            1.0
        } else {
            db_to_gain(range_db)
        };
        let time = if target > envelope.gain {
            attack_ms
        } else {
            release_ms
        };
        envelope.gain = smooth(envelope.gain, target, time, sample_rate);
        envelope.gain
    }

    /// One frame of gain for one detection slot: the verbatim hard gate while
    /// this frame's samples sit on its parameters, the continuous expander
    /// curve otherwise (design 27, S3a-5c). The decision is evaluated per
    /// frame (R-cu): `duck` is block-constant (a Bool), but `ratio` and
    /// `knee` are this frame's ramp samples from the same `[FloatRamp;
    /// 7].sample(frame)` pass as the core values. A finished ramp returns its
    /// bare target (`FloatRamp::at_progress`), so pulling ratio back to 100
    /// and knee back to 0 resumes the hard gate exactly, with no 1-ULP
    /// residue of the interpolation keeping the formula path alive. Neither
    /// the path switch nor a duck switch resets any state: envelope, gain,
    /// hold and open hand over as they stand, so the gain glides from its
    /// current value toward the new target instead of clicking.
    fn frame_gain(
        envelope: &mut GateEnvelope,
        peak: f64,
        values: [f64; 7],
        duck: bool,
        downward: bool,
        sr: f64,
    ) -> f64 {
        let [core @ .., ratio, knee] = values;
        if !downward && !duck && ratio >= 100.0 && knee == 0.0 {
            Self::envelope_gain(envelope, peak, core, sr)
        } else {
            Self::expander_gain(envelope, peak, values, duck, downward, sr)
        }
    }

    /// Advances one channel's gate state with the continuous target of the
    /// expander (or duck) curve and returns the frame's gain (design 27,
    /// S3a-5c, R-cv). The envelope follower and the open/hold decision are
    /// the hard gate's expressions verbatim; the target gain differs:
    ///
    /// * the shared knee curve is the target attenuation's sole source of
    ///   truth. The post-update envelope converts to dB (`-inf` at exact
    ///   silence, so `log10` never sees a zero) and feeds the curve with the
    ///   overshoot — `threshold − level` in gate mode (the compressor's
    ///   `above` with its operands swapped) and `level − threshold` in duck
    ///   mode. The curve applies at every level, so attenuation ramps in
    ///   smoothly through the knee/2 band on each side of the threshold;
    ///   `open` never clamps the target to unity — it only drives the hold
    ///   counter;
    /// * while the detector holds (open, envelope below the threshold) the
    ///   target freezes at the curve's threshold value — `slope·knee/8`,
    ///   zero for the hard knee — so hold still bridges the gap instead of
    ///   becoming a no-op on the continuous paths, resuming the curve when
    ///   the hold expires;
    /// * the attenuation is capped by the range floor, which also folds the
    ///   infinite overshoot of deep silence onto a finite gain;
    /// * the time constant follows the gain movement direction of each mode
    ///   (R-ai): gate mode keeps the hard gate's rising-uses-attack, duck
    ///   mode mirrors it into falling-uses-attack.
    ///
    /// With knee 0 this is bit-identical to the per-state clamp it replaced:
    /// the curve is 0 dB at and above the threshold (the `above <= −knee/2`
    /// branch with a zero knee), which is exactly what the clamp produced
    /// while open, so the default gate keeps rendering the same samples.
    ///
    /// First-frame initialization follows the mode (R-ai): the duck's resting
    /// state is unattenuated (its deep-below-threshold curve value is 0 dB),
    /// the expander's is the range floor like the hard gate; `open` starts
    /// `false` either way. The `initialized` guard keeps this a first-frame-
    /// only event, so a duck switch later in the run never re-seeds the gain.
    fn expander_gain(
        envelope: &mut GateEnvelope,
        peak: f64,
        values: [f64; 7],
        duck: bool,
        downward: bool,
        sr: f64,
    ) -> f64 {
        let [
            threshold_db,
            attack_ms,
            release_ms,
            hold_ms,
            range_db,
            ratio,
            knee,
        ] = values;
        let sample_rate = sanitize_sample_rate(sr);
        if !envelope.initialized {
            envelope.gain = if duck || (downward && ratio == 1.0) {
                1.0
            } else {
                db_to_gain(range_db)
            };
            envelope.initialized = true;
        }
        if peak >= envelope.envelope {
            envelope.envelope = smooth(envelope.envelope, peak, attack_ms, sample_rate);
        } else {
            envelope.envelope = smooth(envelope.envelope, peak, release_ms, sample_rate);
        }
        let threshold = db_to_gain(threshold_db);
        if envelope.envelope >= threshold {
            envelope.open = true;
            envelope.hold_elapsed_frames = 0;
        } else if envelope.open {
            let hold_frames = (hold_ms * sample_rate / 1_000.0).ceil() as u64;
            if envelope.hold_elapsed_frames < hold_frames {
                envelope.hold_elapsed_frames = envelope.hold_elapsed_frames.saturating_add(1);
            } else {
                envelope.open = false;
            }
        }
        let level_db = if envelope.envelope > 0.0 {
            20.0 * envelope.envelope.log10()
        } else {
            f64::NEG_INFINITY
        };
        // Zero slope (ratio exactly 1.0, the domain floor) attenuates nothing
        // at any level, knee and mode included. The curve would otherwise
        // turn an infinite overshoot — exact silence in gate mode, full
        // scale in duck mode — into `0 · inf = NaN`, which `min` folds onto
        // the range floor: ratio 1 would slam shut on every silent span
        // (R-cw). The compressor's own detector level never sees this cell,
        // so its curve stays untouched.
        let held = envelope.open && envelope.envelope < threshold;
        let att_db = if downward {
            let level = if held { threshold_db } else { level_db };
            Expander::target_reduction(level, threshold_db, ratio, knee, range_db)
        } else if ratio == 1.0 {
            0.0
        } else if duck {
            Compressor::target_reduction(level_db, threshold_db, ratio, knee)
        } else {
            Compressor::target_reduction(threshold_db, level_db, ratio, knee)
        };
        let att_db = if !downward && held {
            Compressor::target_reduction(threshold_db, threshold_db, ratio, knee)
        } else {
            att_db
        };
        let att_db = att_db.min(-range_db);
        let target = db_to_gain(-att_db);
        // The time constant follows the gain movement direction of each mode
        // (R-ai): gate mode is today's rising-uses-attack, duck mode mirrors
        // it into falling-uses-attack.
        let time = if (target > envelope.gain) == duck {
            release_ms
        } else {
            attack_ms
        };
        envelope.gain = smooth(envelope.gain, target, time, sample_rate);
        envelope.gain
    }

    /// The published detector reading (R-p, R-bx). Linked frames advance only
    /// slot 0 and every channel renders with its gain (R-ae), so after a
    /// linked frame the reading is slot 0's value — exactly what the
    /// pre-sidechain kernel published. Unlinked frames keep every slot live,
    /// so there the reading is the largest per-channel attenuation.
    fn published_reduction_db(&self) -> f64 {
        if self.was_linked {
            (-20.0 * self.envelopes[0].gain.log10()).max(0.0)
        } else {
            self.envelopes
                .iter()
                .map(|envelope| (-20.0 * envelope.gain.log10()).max(0.0))
                .reduce(f64::max)
                .unwrap_or(0.0)
        }
    }

    /// One kernel for both transports. In-place storage reads the value it is
    /// about to replace, so detection must complete before any linked channel
    /// of the frame is overwritten — the read fold precedes the write loop.
    ///
    /// `feed` carries port 1's read-only block when the sidechain port is
    /// connected and `None` when it is not; a connected zero-width feed is
    /// folded to unconnected here (`feed_width == 0` maps to `None`), a
    /// shape `validate_io` already makes unreachable. `controls` is the
    /// block-constant discrete schema, duck switch included; the filter
    /// frequencies and the stereo link ride per-frame ramp samples in
    /// `side_ramps` (HPF, LPF, link), and `ramps` carries the expander's
    /// ratio and knee beside the five core floats.
    fn process_linked<S: ProcessingSample, Io: FrameIo<S>>(
        &mut self,
        io: &mut Io,
        feed: Option<AudioBlock<'_, S>>,
        ramps: [FloatRamp; 7],
        side_ramps: [FloatRamp; 3],
        controls: GateControls,
        sample_rate: f64,
    ) {
        // The kernel learns its rate from the context every block (as before);
        // stationary rates hit the conditioner's coefficient caches.
        self.conditioner.set_sample_rate(sample_rate);
        let mut point = self.signal.as_mut().and_then(DynamicsSignals::block);
        let channels = io.channel_count();
        for frame in 0..io.frames() {
            // Complete detection before overwriting any linked channel.
            for channel in 0..channels {
                self.main_frame[channel] = io.read(channel, frame);
            }
            let feed_width = feed.as_ref().map_or(0, |feed| feed.channel_count());
            if let Some(feed) = feed.as_ref() {
                for channel in 0..feed_width {
                    self.side_frame[channel] = feed.channel(channel)[frame].to_f64();
                }
            }
            let values = ramps.map(|ramp| ramp.sample(frame));
            let [hpf_hz, lpf_hz, link] = side_ramps.map(|ramp| ramp.sample(frame));
            // Disjoint-field borrows: `sc` keeps the conditioner and its
            // (possibly borrowed-back) detection slice alive, while the
            // envelope, gain and flag updates below go through other fields.
            let sc = self.conditioner.frame(
                &self.main_frame[..channels],
                (feed_width > 0).then(|| &self.side_frame[..feed_width]),
                SidechainFrame {
                    source: controls.sidechain.source,
                    audition: controls.sidechain.audition,
                    hpf_enabled: controls.sidechain.hpf_enabled,
                    hpf_freq_hz: hpf_hz,
                    lpf_enabled: controls.sidechain.lpf_enabled,
                    lpf_freq_hz: lpf_hz,
                },
            );
            if link >= 1.0 {
                // Linked fast path (the link >= 1.0 clause of R-aj),
                // numerically the pre-sidechain kernel: the amplitude maximum
                // drives slot 0's envelope and its gain serves every channel.
                // On the default parameters `frame_gain` dispatches to the
                // verbatim hard gate, so this path stays bit-identical to it
                // (golden).
                let peak = (0..channels)
                    .fold(0.0_f64, |peak, channel| peak.max(sc.samples[channel].abs()));
                let gain = Self::frame_gain(
                    &mut self.envelopes[0],
                    peak,
                    values,
                    controls.duck,
                    controls.downward,
                    sample_rate,
                );
                if let Some(point) = point.as_deref_mut() {
                    point.observe(self.envelopes[0].envelope, gain, 0., 0.);
                }
                self.gains[..channels].fill(gain);
                self.was_linked = true;
            } else {
                // Leaving the linked path seeds every slot with slot 0's
                // running state so the per-channel envelopes continue from it
                // instead of restarting from silence (R-ae).
                if self.was_linked {
                    let seed = self.envelopes[0];
                    self.envelopes.fill(seed);
                }
                self.was_linked = false;
                // R-aj: the link blends in the amplitude domain — each
                // channel feeds its own envelope with its level pulled toward
                // the loudest channel's.
                let peak_max = (0..channels)
                    .fold(0.0_f64, |peak, channel| peak.max(sc.samples[channel].abs()));
                for channel in 0..channels {
                    let peak = linked_amplitude(sc.samples[channel].abs(), peak_max, link);
                    self.gains[channel] = Self::frame_gain(
                        &mut self.envelopes[channel],
                        peak,
                        values,
                        controls.duck,
                        controls.downward,
                        sample_rate,
                    );
                    if let Some(point) = point.as_deref_mut() {
                        point.observe(
                            self.envelopes[channel].envelope,
                            self.gains[channel],
                            0.,
                            0.,
                        );
                    }
                }
            }
            for channel in 0..channels {
                let out = io.read(channel, frame) * self.gains[channel];
                // Audition blends the conditioned detection signal in; the
                // plain path must not add a single multiplication (R-af).
                let out = if sc.audition_mix > 0.0 {
                    (1.0 - sc.audition_mix) * out + sc.audition_mix * sc.samples[channel]
                } else {
                    out
                };
                io.write(channel, frame, S::from_f64(out));
            }
        }
    }
}

impl<S: ProcessingSample> RtProcessor<S> for Gate {
    fn signal_bindings(&self) -> &[ErasedBinding] {
        DynamicsSignals::bindings(&self.signal)
    }

    fn validate_io(&self, io: &PreparedIo) -> Result<(), ProcessorError> {
        // The sidechain contract admits the optional detection feed; the
        // budget prepared at construction caps the main width (Eq precedent).
        validate_sidechain_io(io)?;
        if io
            .input_channels(0)
            .is_some_and(|width| width <= self.envelopes.len())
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
        self.process_dynamics(ctx, io, params, signals, false);
    }
}

impl Gate {
    // Both processors drive the same detector, hold counter and gain smoother.
    // The downward expander has no Duck parameter and its own ratio law.
    pub(super) fn process_dynamics<S: ProcessingSample>(
        &mut self,
        ctx: &ProcessContext,
        io: ProcessIo<'_, S>,
        params: ProcessParameters<'_>,
        signals: crate::signal::ProcessSignals<'_>,
        downward: bool,
    ) {
        let ramps: [_; 7] = std::array::from_fn(|index| {
            params
                .float(ParameterId(index as u32))
                .expect("validated gate parameter")
        });
        let side_ramps: [_; 3] = [Self::SC_HPF_FREQ, Self::SC_LPF_FREQ, Self::SC_LINK]
            .map(|id| params.float(id).expect("validated gate parameter"));
        // The discrete schema rides the block-constant parameter state (a
        // discrete change applies at a block boundary), decoded exactly like
        // `resolve_settings` decodes it. The duck switch joins the gate's own
        // Bools; its per-frame weight lives in `frame_gain`'s dispatch.
        let source = match params
            .discrete(Self::SC_SOURCE)
            .expect("validated gate parameter")
        {
            ParamValue::Int(value) => SidechainSource::from_int(value),
            _ => unreachable!("validated int parameter"),
        };
        let duck = !downward && params.discrete(Self::DUCK) == Some(ParamValue::Bool(true));
        let [audition, hpf_enabled, lpf_enabled] = [
            Self::SC_AUDITION,
            Self::SC_HPF_ENABLED,
            Self::SC_LPF_ENABLED,
        ]
        .map(
            |id| match params.discrete(id).expect("validated gate parameter") {
                ParamValue::Bool(value) => value,
                _ => unreachable!("validated bool parameter"),
            },
        );
        let controls = GateControls {
            downward,
            sidechain: SidechainControls {
                source,
                audition,
                hpf_enabled,
                lpf_enabled,
            },
            duck,
        };
        let mut signals = signals;
        DynamicsSignals::begin_point(&mut self.signal, &mut signals);
        linked_io!(
            io,
            self,
            "gate",
            with_side,
            ramps,
            side_ramps,
            controls,
            ctx.processing_sr
        );
        if ctx.frames != 0
            && let Some(signal) = &self.signal
        {
            signal.publish_reduction(&mut signals, || self.published_reduction_db() as f32);
            // R-cy: the conditioner remembers the frame's observed source, so
            // this is one field read beside the reduction — no re-derived
            // selection match (design 27, S3a-7a, R-cy).
            let source = self.conditioner.effective_source();
            signal.publish_effective_source(&mut signals, source);
            signal.publish_point(&mut signals, PointDomain::Gain, source);
        }
    }
}
