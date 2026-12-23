//! Live spectrum observations behind the analyzer card's body: the engine's
//! FFT windows, relayed onto the application bus by the managed bridge, are
//! subscribed here, projected onto an ISO 266 fractional-octave grid in
//! dBFS, and decayed in the dB domain — so an idle card parks at the floor
//! exactly like the meters do, and silence stands the frame loop down.
//!
//! The session-wide [`SpectrumViewOptions`] may swap that default ballistics
//! for a wall-clock power average and add an independent max-hold line; both
//! are display treatment, never a change to the measured projection.

#[cfg(any(test, feature = "gpui-test"))]
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use moiren_core::graph::NodeId;
use moiren_engine::spectrum::{SpectrumSettings, SpectrumWindow};
use moiren_signal::{PublisherStatus, Subscriber, SubscriptionOptions, Topic, TopicLifecycle};

use super::table::{SubscriptionTable, TopicSubscription};
use super::{MeterFault, MeterStatus, SPECTRUM_FLOOR_DB, STALE_AFTER};
use crate::service::{AppHandle, AppSnapshot, SpectrumTopic};

/// The analyzer's projection knobs, gathered as the one seam future
/// parameter wiring plugs into at the code level (the UI does not expose
/// them yet): band resolution, the curve's sampling step, grid anchor and
/// extent, the window's effective-noise bandwidth, and the display's dBFS
/// bounds. Defaults are the shipping analyzer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SpectrumParams {
    /// Band width in octaves — 1/12, the ISO 266 fractional-octave grid.
    /// This is the measurement bandwidth: it never narrows.
    pub(crate) band_octaves: f64,
    /// Display sampling step in octaves. The live curve evaluates the same
    /// 1/12-octave analysis filter four times per band, so a narrow peak
    /// moves across the axis in quarter-band steps instead of jumping
    /// between two band centers, while every point still measures a full
    /// 1/12-octave band. Neighboring points' windows overlap by three
    /// quarters.
    pub(crate) step_octaves: f64,
    /// The base-2 grid's anchor and extent.
    pub(crate) reference_hz: f64,
    pub(crate) low_hz: f64,
    pub(crate) high_hz: f64,
    /// Hann effective-noise bandwidth in bins (N·Σw²/Σw² = 1.5).
    pub(crate) enbw_bins: f64,
    /// Display floor and ceiling in dBFS.
    pub(crate) floor_db: f32,
    pub(crate) ceiling_db: f32,
}

impl Default for SpectrumParams {
    fn default() -> Self {
        Self {
            band_octaves: 1. / 12.,
            step_octaves: 1. / 48.,
            reference_hz: 1000.,
            low_hz: SPECTRUM_NOMINAL_SPAN_HZ.0,
            high_hz: SPECTRUM_NOMINAL_SPAN_HZ.1,
            enbw_bins: 1.5,
            floor_db: super::SPECTRUM_FLOOR_DB,
            ceiling_db: 0.,
        }
    }
}

/// The nominal axis span before any window lands: the default grid's own
/// bounds at a rate whose Nyquist clears 20 kHz (a test pins the two
/// together).
pub(crate) const SPECTRUM_NOMINAL_SPAN_HZ: (f64, f64) = (19.686_266_405, 20_158.736_798);

/// Band level release in dB per second; the display falls at this rate
/// between windows and parks at the floor, where frames stop.
const RELEASE_DB_PER_SEC: f32 = 30.;

/// Depth for spectrum subscriptions, matching the app topic registration.
const SPECTRUM_STREAM_DEPTH: usize = 4;

/// Motion under this many dB is sub-pixel on a 200 px body: not a change.
const CHANGED_EPSILON_DB: f32 = 0.05;

/// Averaging time constants for the optional smoothed traces, applied to
/// elapsed wall clock in the power domain.
const LIGHT_SMOOTHING: Duration = Duration::from_millis(100);
const STEADY_SMOOTHING: Duration = Duration::from_millis(300);

/// How long the optional peak line holds a fresh maximum before releasing
/// at [`RELEASE_DB_PER_SEC`].
const PEAK_HOLD: Duration = Duration::from_millis(500);

/// Session-wide temporal treatment of the measured trace. Every spectrum in
/// the session shares one choice; it is display ballistics only and never
/// touches the FFT projection or a band's measured level.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum SpectrumSmoothing {
    /// No averaging: rise instantly to every window and fall at 30 dB/s
    /// between windows. The shipping default.
    #[default]
    Instant,
    /// A 100 ms wall-clock power average.
    Light,
    /// A 300 ms wall-clock power average.
    Steady,
}

impl SpectrumSmoothing {
    /// Every choice, in presentation order.
    pub(crate) const ALL: [Self; 3] = [Self::Instant, Self::Light, Self::Steady];

    /// The averaging constant, or `None` for the unsmoothed trace.
    pub(crate) fn time_constant(self) -> Option<Duration> {
        match self {
            Self::Instant => None,
            Self::Light => Some(LIGHT_SMOOTHING),
            Self::Steady => Some(STEADY_SMOOTHING),
        }
    }
}

/// Whether the analyzer paints its independent max-hold line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum SpectrumPeakHold {
    /// No peak line. The shipping default.
    #[default]
    Off,
    /// Hold each point's recent maximum for 500 ms, then release it at
    /// 30 dB/s. The line never sits under the displayed measurement, so it
    /// cannot show a peak weaker than the curve.
    On,
}

/// The analyzer's session-wide view options. [`NodeSpectra`] owns one copy
/// and applies it to every node's subscription on the next pump; these are
/// display treatment, not measurement parameters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct SpectrumViewOptions {
    pub(crate) smoothing: SpectrumSmoothing,
    pub(crate) peak_hold: SpectrumPeakHold,
}

/// The analyzer's frequency axis: ISO 266 base-2 centers at 1/12-octave
/// spacing anchored on 1 kHz, kept only up to the running sample rate's
/// Nyquist. Points are equally spaced in log2 frequency — equally spaced on
/// the card's logarithmic axis, at whatever span survives the clamp.
///
/// The projection may sample this axis more finely than the 1/12-octave
/// band spacing ([`OctaveGrid::new`] follows [`SpectrumParams::step_octaves`]);
/// [`OctaveGrid::twelfth`] is the one-point-per-band ISO grid the capture
/// and reference paths use. Band width is always the 1/12-octave analysis
/// filter, independent of the sampling step.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct OctaveGrid {
    /// Center frequencies, ascending, 1 kHz-anchored.
    pub(crate) centers: Box<[f64]>,
    band_octaves: f64,
}

impl OctaveGrid {
    /// The one-point-per-band ISO grid; only the injected-curve path and
    /// the tests consume it, so ordinary builds leave it out.
    #[cfg(any(test, feature = "gpui-test"))]
    pub(crate) fn twelfth(sample_rate: f64) -> Self {
        let params = SpectrumParams::default();
        Self::with_step(params, params.band_octaves, sample_rate)
    }

    pub(crate) fn new(params: SpectrumParams, sample_rate: f64) -> Self {
        Self::with_step(params, params.step_octaves, sample_rate)
    }

    fn with_step(params: SpectrumParams, step_octaves: f64, sample_rate: f64) -> Self {
        // Grid steps count fractional octaves from the reference: a point's
        // k is log2(f/reference)/step_octaves, so the extent's ks are that
        // of the bounds, clamped to whole steps inside them. The epsilon
        // keeps an exactly-on-a-point bound (the default grid's own edges)
        // from falling off to the neighboring step through float rounding;
        // it is kept in octaves so a finer sampling step does not shrink
        // the tolerance along with the step.
        const K_EPSILON_OCTAVES: f64 = 1e-9;
        let epsilon_steps = K_EPSILON_OCTAVES / step_octaves;
        let steps_of = |hz: f64| (hz / params.reference_hz).log2() / step_octaves;
        let low_k = (steps_of(params.low_hz) - epsilon_steps).ceil() as i32;
        let high_k = (steps_of(params.high_hz) + epsilon_steps).floor() as i32;
        let nyquist = (sample_rate / 2.).max(params.reference_hz);
        let centers = (low_k..=high_k)
            .map(|k| params.reference_hz * 2f64.powf(f64::from(k) * step_octaves))
            .filter(|center| *center <= nyquist)
            .collect::<Vec<_>>();
        Self {
            centers: centers.into(),
            band_octaves: params.band_octaves,
        }
    }

    /// The point's band edges in Hz, half a band either side of it.
    fn band(&self, index: usize) -> (f64, f64) {
        let factor = 2f64.powf(self.band_octaves / 2.);
        (self.centers[index] / factor, self.centers[index] * factor)
    }

    pub(crate) fn lo_hz(&self) -> f64 {
        self.centers.first().copied().unwrap_or(1000.)
    }

    pub(crate) fn hi_hz(&self) -> f64 {
        self.centers.last().copied().unwrap_or(1000.)
    }
}

/// One curve ready for presentation: the decayed dB points plus the
/// logarithmic axis span they are spread over.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SpectrumCurve<'a> {
    pub(crate) points: &'a [f32],
    /// Optional max-hold trace, sampled on exactly the same axis.
    pub(crate) peaks: Option<&'a [f32]>,
    pub(crate) lo_hz: f64,
    pub(crate) hi_hz: f64,
}

/// Project one window's one-sided magnitudes onto the grid, as a
/// fractional-octave band-power spectrum with effective-noise-bandwidth
/// normalization — the standard FFT-analyzer band level (Heinzel et al.,
/// *Spectrum and spectral density estimation with the DFT*, ENBW; IEC
/// 61260 fractional-octave banding):
///
/// `L_band = 10·log10( (Σ_band wₖ·aₖ²) / ENBW )`
///
/// The engine's magnitudes `aₖ` are Hann coherent-gain normalized to
/// sinusoid amplitudes, and the Hann window spreads a bin-centered tone
/// over exactly ENBW (1.5 bins) of power, so a tone reads its true
/// amplitude at 0 dBFS while broadband power accumulates across every bin
/// the band covers — the band grows by 10·log10(bins) as bands widen with
/// frequency, instead of a single-bin maximum reading small at the top
/// end. The result is independent of the FFT size. Each bin joins the
/// bands it overlaps with its overlap fraction (a bin covers half a bin
/// width either side of its center). No band integrates over less than
/// the transform's own resolution bandwidth — ENBW bins of Hann — a
/// narrower band widens to that around its own center, so points spaced
/// closer than the resolution bandwidth trace the analysis filter's
/// continuous response instead of snapping to their nearest bin
/// (Keysight AN 150, *Spectrum Analysis Basics*: a trace point reads
/// the power inside the resolution bandwidth around it); at the axis
/// edges the window is clipped by the transform's usable span and
/// reads only the width it covers. DC never joins a band, and channels
/// combine as the maximum of their band powers.
///
/// Bands are measured independently, so the grid may sample the axis more
/// finely than the bands are wide: each point still reads a full
/// `band_octaves` band, and adjacent points' windows overlap. A peak that
/// sits on a band boundary then always has a point centered near it,
/// instead of splitting its power between two neighboring band centers.
///
/// The per-bin power prefix makes each band a pair of lookups rather than
/// a scan of every bin the band covers — the projection costs one pass
/// over the bins plus one lookup per point, even at 1/48-octave sampling.
/// `prefix` is reused across frames by the caller so a steady-state window
/// never allocates.
pub(crate) fn project_spectrum(
    bins: &[f32],
    header: &SpectrumWindow,
    grid: &OctaveGrid,
    params: &SpectrumParams,
    prefix: &mut Vec<f64>,
    out: &mut [f32],
) {
    let bins_per_channel = header.fft_size / 2 + 1;
    let bin_hz = header.sample_rate / header.fft_size as f64;
    let level_of =
        |power: f64| -> f32 { (10. * (power.max(1e-18) / params.enbw_bins).log10()) as f32 };
    out.fill(f32::MIN);
    for amplitudes in bins.chunks_exact(bins_per_channel) {
        fill_power_prefix(amplitudes, prefix);
        for (index, point) in out.iter_mut().enumerate() {
            let (low, high) = grid.band(index);
            let center = grid.centers[index];
            // The resolution-bandwidth floor: a band never integrates over
            // less than ENBW bins, centered on its own center.
            let width = (high - low).max(params.enbw_bins * bin_hz);
            let power = (integrated_power(prefix, amplitudes, bin_hz, center + width / 2.)
                - integrated_power(prefix, amplitudes, bin_hz, center - width / 2.))
            .max(0.);
            *point = (*point).max(level_of(power));
        }
    }
    for point in out.iter_mut() {
        *point = point.clamp(params.floor_db, params.ceiling_db);
    }
}

/// `prefix[j]` is the power of the bins below bin `j` (DC never joins a
/// band), so the power inside any frequency window is a prefix difference
/// plus one fractional bin.
fn fill_power_prefix(amplitudes: &[f32], prefix: &mut Vec<f64>) {
    prefix.clear();
    prefix.reserve(amplitudes.len() + 1);
    let mut total = 0.;
    prefix.push(0.);
    for (bin, amplitude) in amplitudes.iter().enumerate() {
        if bin > 0 {
            total += f64::from(*amplitude).powi(2);
        }
        prefix.push(total);
    }
}

/// The power under `hz` of the piecewise-constant bin-density the projection
/// integrates: bin `b` covers `[(b - ½)·bin_hz, (b + ½)·bin_hz]` at its
/// power, and the span below the first bin's footprint joins no band.
fn integrated_power(prefix: &[f64], amplitudes: &[f32], bin_hz: f64, hz: f64) -> f64 {
    let bins = prefix.len() - 1;
    let half_bin = bin_hz / 2.;
    if hz <= half_bin {
        return 0.;
    }
    // The top bin's footprint ends half a bin past Nyquist; the transform
    // contributes nothing above it.
    if hz >= (bins as f64 - 0.5) * bin_hz {
        return prefix[bins];
    }
    let position = hz / bin_hz + 0.5;
    let bin = (position.floor() as usize).min(bins - 1);
    let fraction = (position - bin as f64).clamp(0., 1.);
    prefix[bin] + fraction * f64::from(amplitudes[bin]).powi(2)
}

/// One wall-clock step of a smoothed trace: a one-pole average toward the
/// target in the power domain, weighted by elapsed time rather than frames.
/// A step within one display epsilon snaps to the target, so silence parks
/// exactly on the floor instead of approaching it asymptotically.
fn smooth_step(current_db: f32, target_db: f32, fraction: f64) -> f32 {
    if current_db == target_db {
        return target_db;
    }
    let current = 10f64.powf(f64::from(current_db) / 10.);
    let target = 10f64.powf(f64::from(target_db) / 10.);
    let next = current + (target - current) * fraction;
    let next_db = (10. * next.log10()) as f32;
    if (next_db - target_db).abs() <= CHANGED_EPSILON_DB {
        target_db
    } else {
        next_db
    }
}

/// Step the measured trace by `elapsed` wall-clock seconds. The default
/// [`SpectrumSmoothing::Instant`] keeps the original ballistics: fall toward
/// the newest projection at [`RELEASE_DB_PER_SEC`], with the elapsed span
/// capped so one stalled frame cannot swallow the whole curve.
fn step_curve(points: &mut [f32], targets: &[f32], smoothing: SpectrumSmoothing, elapsed: f32) {
    match smoothing.time_constant() {
        None => {
            let release = RELEASE_DB_PER_SEC * elapsed.min(0.25);
            for (point, target) in points.iter_mut().zip(targets) {
                *point = (*point - release).max(*target);
            }
        }
        Some(tau) => {
            let fraction = 1. - (-f64::from(elapsed) / tau.as_secs_f64()).exp();
            for (point, target) in points.iter_mut().zip(targets) {
                *point = smooth_step(*point, *target, fraction);
            }
        }
    }
}

/// Fold one projection into the peak line: a new or equal maximum resets
/// that point's hold; a quieter window leaves the held value and its
/// countdown alone.
fn observe_peaks(peaks: &mut [f32], hold_left: &mut [f32], projected: &[f32]) {
    for ((peak, held), target) in peaks.iter_mut().zip(hold_left.iter_mut()).zip(projected) {
        if *target >= *peak {
            *peak = *target;
            *held = PEAK_HOLD.as_secs_f32();
        }
    }
}

/// Step the peak line by `elapsed` wall-clock seconds: wait out each point's
/// remaining hold, then release at [`RELEASE_DB_PER_SEC`]. The line may
/// never fall under the live measurement (`targets`) or the displayed curve
/// (`curve`), so it cannot paint a peak below the trace it summarizes.
fn step_peaks(
    peaks: &mut [f32],
    hold_left: &mut [f32],
    targets: &[f32],
    curve: &[f32],
    elapsed: f32,
) {
    for (((peak, held), target), shown) in peaks
        .iter_mut()
        .zip(hold_left.iter_mut())
        .zip(targets)
        .zip(curve)
    {
        let floor = target.max(*shown);
        let released_for = (elapsed - *held).max(0.);
        *held = (*held - elapsed).max(0.);
        let next = (*peak - RELEASE_DB_PER_SEC * released_for).max(floor);
        *peak = if (next - floor).abs() <= CHANGED_EPSILON_DB {
            floor
        } else {
            next
        };
    }
}

/// The per-tick context every spectrum subscription reads: the projection
/// knobs plus the session-wide view options.
#[derive(Debug, Clone, Copy, PartialEq)]
struct SpectrumContext {
    params: SpectrumParams,
    options: SpectrumViewOptions,
}

/// The per-node spectrum table: one [`SpectrumSubscription`] per visible
/// node (outliving visibility by the shared grace window), plus the payload
/// state the lifecycle does not own — the projection parameters, the
/// session-wide view options, and the capture/test curve injections.
pub struct NodeSpectra {
    /// The projection's knobs — today the shipping defaults, tomorrow the
    /// seam parameter wiring sets — and the view options the analyzer
    /// controls share across every node.
    context: SpectrumContext,
    table: SubscriptionTable<SpectrumSubscription>,
    /// Curves placed without a session, for captures and tests.
    #[cfg(any(test, feature = "gpui-test"))]
    injected: BTreeMap<NodeId, Box<[f32]>>,
}

struct SpectrumSubscription {
    topic: Topic<SpectrumTopic>,
    params: SpectrumParams,
    options: SpectrumViewOptions,
    ticket: Option<crate::service::SubscriptionTicket<SpectrumTopic>>,
    subscriber: Option<Subscriber<SpectrumTopic>>,
    sequence_fence: u64,
    last_delivery: Option<Instant>,
    last_window: Option<(u64, u64)>,
    /// The grid the projection sits on, rebuilt when the running sample
    /// rate changes (an FFT size change arrives as a new topic instead).
    grid: Option<(f64, OctaveGrid)>,
    /// Latest projection: the wake-bearing raw observation.
    targets: Option<Box<[f32]>>,
    /// A spare projection buffer so steady-state windows never allocate.
    scratch: Option<Box<[f32]>>,
    /// The per-bin power prefix the projection reuses across windows.
    prefix: Vec<f64>,
    /// Decayed presentation reading, what the card paints.
    points: Option<Box<[f32]>>,
    /// The optional max-hold line and each point's remaining hold, both
    /// allocated only while [`SpectrumPeakHold::On`] and reused across
    /// windows.
    peaks: Option<Box<[f32]>>,
    hold_left: Option<Box<[f32]>>,
    decayed_at: Option<Instant>,
    /// Whether a view-option change has not woken the interface yet.
    options_changed: bool,
    status: MeterStatus,
}

impl NodeSpectra {
    pub(crate) fn new(handle: AppHandle) -> Self {
        Self {
            context: SpectrumContext {
                params: SpectrumParams::default(),
                options: SpectrumViewOptions::default(),
            },
            table: SubscriptionTable::new(handle),
            #[cfg(any(test, feature = "gpui-test"))]
            injected: Default::default(),
        }
    }

    /// Choose the session's smoothing and peak-line treatment. Every node's
    /// subscription picks it up on the next pump; changing it wakes the
    /// interface once.
    pub(crate) fn set_options(&mut self, options: SpectrumViewOptions) {
        self.context.options = options;
    }

    /// The session's current view options, for the analyzer controls.
    pub(crate) fn options(&self) -> SpectrumViewOptions {
        self.context.options
    }

    pub(crate) fn update(
        &mut self,
        snapshot: &AppSnapshot,
        visible: impl IntoIterator<Item = NodeId>,
    ) -> bool {
        self.update_at(snapshot, visible, Instant::now())
    }

    pub(crate) fn update_at(
        &mut self,
        snapshot: &AppSnapshot,
        visible: impl IntoIterator<Item = NodeId>,
        now: Instant,
    ) -> bool {
        let (context, table) = (&self.context, &mut self.table);
        table.update_at(
            snapshot,
            visible,
            context,
            |id| snapshot.signal_topics.node_spectra.get(&id).cloned(),
            now,
        )
    }

    /// Whether every observed curve has decayed to the floor, so the
    /// animation loop can stand down until fresh data lifts a band. A peak
    /// line still releasing holds frames; one parked at the floor does not.
    pub(crate) fn at_rest(&self) -> bool {
        self.table.values().all(SpectrumSubscription::at_rest)
    }

    pub(crate) fn curve(&self, id: NodeId) -> Option<SpectrumCurve<'_>> {
        #[cfg(any(test, feature = "gpui-test"))]
        if let Some(points) = self.injected.get(&id) {
            let grid = OctaveGrid::twelfth(48_000.);
            return Some(SpectrumCurve {
                points,
                peaks: None,
                lo_hz: grid.lo_hz(),
                hi_hz: grid.hi_hz(),
            });
        }
        let subscription = self.table.get(id)?;
        let points = subscription.points.as_deref()?;
        let (_, grid) = subscription.grid.as_ref()?;
        Some(SpectrumCurve {
            points,
            peaks: subscription
                .peaks
                .as_deref()
                .filter(|_| self.context.options.peak_hold == SpectrumPeakHold::On),
            lo_hz: grid.lo_hz(),
            hi_hz: grid.hi_hz(),
        })
    }

    pub(crate) fn status(&self, id: NodeId) -> MeterStatus {
        self.table
            .get(id)
            .map(|subscription| subscription.status.clone())
            .unwrap_or(MeterStatus::Waiting)
    }

    /// Place a curve without a running session, for captures and tests;
    /// it shadows whatever a subscription would paint.
    #[cfg(any(test, feature = "gpui-test"))]
    pub(crate) fn inject_curve(&mut self, id: NodeId, points: &[f32]) {
        self.injected.insert(id, points.to_vec().into_boxed_slice());
    }
}

impl TopicSubscription for SpectrumSubscription {
    /// The analyzer topic: a shape change (an FFT size change) arrives as a
    /// new topic instead of a new header.
    type Topic = Topic<SpectrumTopic>;
    /// The projection parameters and the session-wide view options, applied
    /// to every subscription before it polls.
    type Context = SpectrumContext;

    fn build(handle: AppHandle, topic: &Self::Topic, context: &SpectrumContext) -> Self {
        Self::new(handle, topic.clone(), context.params, context.options)
    }

    fn reads(&self, topic: &Self::Topic) -> bool {
        self.topic == *topic
    }

    fn prepare(&mut self, context: &SpectrumContext) {
        self.set_options(context.options);
    }

    /// Drain the queue, continue the fall, and report the payload's wake
    /// rule: only the projected curve moving, a status change, or a view
    /// option toggle may wake the interface — a publication alone must not,
    /// the rule the level path applies (the decay alone never counts as a
    /// change either).
    fn poll(&mut self, now: Instant) -> bool {
        let status = self.status.clone();
        let options_changed = std::mem::take(&mut self.options_changed);
        let raw_changed = self.poll_windows(now);
        self.advance(now);
        self.status != status || raw_changed || options_changed
    }
}

impl SpectrumSubscription {
    fn new(
        handle: AppHandle,
        topic: Topic<SpectrumTopic>,
        params: SpectrumParams,
        options: SpectrumViewOptions,
    ) -> Self {
        let mut this = Self::unsubscribed(topic);
        this.params = params;
        this.options = options;
        match handle.subscribe_topic(
            this.topic.clone(),
            SubscriptionOptions {
                stream_depth: Some(SPECTRUM_STREAM_DEPTH),
            },
        ) {
            Ok(ticket) => this.ticket = Some(ticket),
            Err(_) => {
                this.status = MeterStatus::Error(MeterFault::SubscribeFailed);
            }
        }
        this
    }

    fn unsubscribed(topic: Topic<SpectrumTopic>) -> Self {
        Self {
            sequence_fence: topic.stats().attempts,
            params: SpectrumParams::default(),
            options: SpectrumViewOptions::default(),
            ticket: None,
            subscriber: None,
            topic,
            last_delivery: None,
            last_window: None,
            grid: None,
            targets: None,
            scratch: None,
            prefix: Vec::new(),
            points: None,
            peaks: None,
            hold_left: None,
            decayed_at: None,
            options_changed: false,
            status: MeterStatus::Waiting,
        }
    }

    /// Apply the session's view options. Turning the peak line off drops
    /// its buffers at once; turning it on starts a fresh line at the next
    /// window.
    fn set_options(&mut self, options: SpectrumViewOptions) {
        if self.options == options {
            return;
        }
        self.options = options;
        self.options_changed = true;
        if options.peak_hold == SpectrumPeakHold::Off {
            self.peaks = None;
            self.hold_left = None;
        }
    }

    /// Drop every presentation buffer — the measured curve, the peak line,
    /// and their clocks — so the next window starts over.
    fn clear_presentation(&mut self) {
        self.targets = None;
        self.points = None;
        self.peaks = None;
        self.hold_left = None;
        self.decayed_at = None;
    }

    fn at_rest(&self) -> bool {
        let below_floor = |values: &[f32]| values.iter().all(|value| *value <= SPECTRUM_FLOOR_DB);
        self.points.as_deref().is_none_or(below_floor)
            && self.peaks.as_deref().is_none_or(below_floor)
    }

    /// Drain the queue; reports whether the projected curve moved (the
    /// decay alone never counts as a change).
    fn poll_windows(&mut self, now: Instant) -> bool {
        let mut raw_changed = false;
        let status = self.topic.status();
        if status.lifecycle == TopicLifecycle::Closed
            || status.publisher == PublisherStatus::NoPublisher
        {
            raw_changed |= self.points.is_some() || self.peaks.is_some();
            self.clear_presentation();
            self.last_delivery = None;
            self.sequence_fence = self.topic.stats().attempts;
            self.last_window = None;
            self.status = MeterStatus::NoPublisher;
            return raw_changed;
        }
        if let Some(ticket) = self.ticket.as_mut() {
            match ticket.try_take() {
                Ok(Some(subscriber)) => {
                    self.ticket = None;
                    self.subscriber = Some(subscriber);
                }
                Ok(None) => {}
                Err(error) => {
                    self.ticket = None;
                    raw_changed |= self.points.is_some() || self.peaks.is_some();
                    self.clear_presentation();
                    self.status = MeterStatus::Error(MeterFault::TakeFailed(error.to_string()));
                    return raw_changed;
                }
            }
        }
        let Some(subscriber) = self.subscriber.as_mut() else {
            self.status = MeterStatus::Waiting;
            return raw_changed;
        };
        let mut published = false;
        while let Some(window) = subscriber.next() {
            let meta = window.meta();
            let header = *window.header();
            let bins = window.elements();
            if !valid_spectrum_window(
                meta.sequence,
                self.sequence_fence,
                header,
                bins,
                self.last_window,
            ) {
                continue;
            }
            let epoch_changed = self
                .last_window
                .is_some_and(|(epoch, _)| epoch != header.timeline_epoch);
            self.sequence_fence = meta.sequence;
            self.last_window = Some((header.timeline_epoch, header.frame_end));
            self.last_delivery = Some(now);
            self.status = MeterStatus::Live;
            published = true;
            if epoch_changed
                || self
                    .grid
                    .as_ref()
                    .is_none_or(|(rate, _)| *rate != header.sample_rate)
            {
                self.grid = Some((
                    header.sample_rate,
                    OctaveGrid::new(self.params, header.sample_rate),
                ));
                // The queue is borrowed while this window is leased.
                self.targets = None;
                self.points = None;
                self.peaks = None;
                self.hold_left = None;
                self.decayed_at = None;
            }
            let grid = &self.grid.as_ref().expect("grid built above").1;
            let len = grid.centers.len();
            let mut projected = self
                .scratch
                .take()
                .filter(|buffer| buffer.len() == len)
                .unwrap_or_else(|| vec![SPECTRUM_FLOOR_DB; len].into_boxed_slice());
            project_spectrum(
                bins,
                &header,
                grid,
                &self.params,
                &mut self.prefix,
                &mut projected,
            );
            raw_changed |= self.targets.as_deref().is_none_or(|previous| {
                previous
                    .iter()
                    .zip(&projected)
                    .any(|(previous, target)| (previous - target).abs() > CHANGED_EPSILON_DB)
            });
            // The first window after a fresh subscription or a shape change
            // snaps the trace to it instead of averaging up from the floor.
            // The default mode then keeps rising instantly to every window;
            // a smoothed mode leaves the movement to `advance`, which
            // weights it by elapsed wall clock. The fall always continues
            // there.
            let first = self.points.is_none();
            let points = self
                .points
                .get_or_insert_with(|| vec![SPECTRUM_FLOOR_DB; len].into_boxed_slice());
            if first {
                points.copy_from_slice(&projected[..]);
            } else if self.options.smoothing == SpectrumSmoothing::Instant {
                for (point, target) in points.iter_mut().zip(&projected) {
                    *point = (*point).max(*target);
                }
            }
            if self.options.peak_hold == SpectrumPeakHold::On {
                let peaks = self
                    .peaks
                    .get_or_insert_with(|| vec![SPECTRUM_FLOOR_DB; len].into_boxed_slice());
                let hold_left = self
                    .hold_left
                    .get_or_insert_with(|| vec![0.; len].into_boxed_slice());
                observe_peaks(&mut peaks[..], &mut hold_left[..], &projected[..]);
            }
            self.scratch = self.targets.replace(projected);
        }
        if published {
            return raw_changed;
        }
        if self
            .last_delivery
            .is_some_and(|last| now.saturating_duration_since(last) >= STALE_AFTER)
        {
            raw_changed |= self.points.is_some() || self.peaks.is_some();
            self.clear_presentation();
            self.status = MeterStatus::Stale;
        } else if self.last_delivery.is_none() {
            self.status = MeterStatus::Waiting;
        }
        raw_changed
    }

    /// Continue the measured trace and the peak line. Runs on every pump; a
    /// poll that drained no window just keeps both moving toward the floor.
    fn advance(&mut self, now: Instant) {
        let smoothing = self.options.smoothing;
        let Some(points) = self.points.as_deref_mut() else {
            self.decayed_at = None;
            return;
        };
        let elapsed = self.decayed_at.map_or(0., |previous| {
            now.saturating_duration_since(previous).as_secs_f32()
        });
        self.decayed_at = Some(now);
        let targets = self
            .targets
            .as_deref()
            .expect("a displayed curve has targets");
        step_curve(points, targets, smoothing, elapsed);
        if let (Some(peaks), Some(hold_left)) =
            (self.peaks.as_deref_mut(), self.hold_left.as_deref_mut())
        {
            step_peaks(peaks, hold_left, targets, &*points, elapsed);
        }
    }
}

fn valid_spectrum_window(
    sequence: u64,
    sequence_fence: u64,
    header: SpectrumWindow,
    bins: &[f32],
    last_window: Option<(u64, u64)>,
) -> bool {
    sequence > sequence_fence
        && header.timeline_epoch != 0
        && header.frame_end.checked_sub(header.frame_start) == Some(header.fft_size as u64)
        && header.sample_rate.is_finite()
        && header.sample_rate > 0.0
        && SpectrumSettings::valid_fft_size(header.fft_size)
        && header.channels > 0
        && header.channels.checked_mul(header.fft_size / 2 + 1) == Some(bins.len())
        && bins.iter().all(|bin| bin.is_finite() && *bin >= 0.0)
        // Overlapping windows are intentional; only the end must advance.
        && last_window.is_none_or(|(epoch, end)| {
            epoch < header.timeline_epoch || (epoch == header.timeline_epoch && end < header.frame_end)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use moiren_signal::{BlockInit, Bus, BusConfig, PumpBudget};
    use std::time::Duration;

    fn header(fft_size: usize, sample_rate: f64, channels: usize) -> SpectrumWindow {
        SpectrumWindow {
            timeline_epoch: 1,
            frame_start: 0,
            frame_end: fft_size as u64,
            sample_rate,
            fft_size,
            channels,
        }
    }

    /// Channel-major bins, all zero.
    fn silence(fft_size: usize, channels: usize) -> Vec<f32> {
        vec![0.; channels * (fft_size / 2 + 1)]
    }

    #[test]
    fn accepts_overlapping_maximum_size_windows_but_rejects_replays() {
        let size = 65_536;
        let first = header(size, 48_000., 2);
        let next = SpectrumWindow {
            frame_start: 1024,
            frame_end: first.frame_end + 1024,
            ..first
        };
        let bins = silence(size, 2);
        let last = Some((first.timeline_epoch, first.frame_end));
        assert!(valid_spectrum_window(2, 1, next, &bins, last));
        assert!(!valid_spectrum_window(1, 1, next, &bins, last));
        assert!(!valid_spectrum_window(2, 1, first, &bins, last));
        assert!(!valid_spectrum_window(2, 1, next, &bins[1..], last));
        let short = SpectrumWindow {
            frame_start: next.frame_start + 1,
            ..next
        };
        assert!(!valid_spectrum_window(2, 1, short, &bins, last));
    }

    #[test]
    fn twelfth_octave_grid_is_iso_266_anchored_at_one_kilohertz() {
        let grid = OctaveGrid::twelfth(48_000.);
        assert_eq!(grid.centers.len(), 121);
        assert_eq!(grid.centers[68], 1000.);
        assert!(
            (grid.centers[69] / grid.centers[68] - 2f64.powf(1. / 12.)).abs() < 1e-12,
            "points sit a twelfth of an octave apart"
        );
        assert!((grid.lo_hz() - 19.686).abs() < 1e-3, "{}", grid.lo_hz());
        assert!((grid.hi_hz() - 20_158.7).abs() < 0.1, "{}", grid.hi_hz());
        assert!((grid.lo_hz() - SPECTRUM_NOMINAL_SPAN_HZ.0).abs() < 1e-6);
        assert!((grid.hi_hz() - SPECTRUM_NOMINAL_SPAN_HZ.1).abs() < 1e-3);
        // A slow rate clamps the top of the axis at its Nyquist only.
        let slow = OctaveGrid::twelfth(8_000.);
        assert!(slow.hi_hz() <= 4_000.);
        assert_eq!(slow.lo_hz(), grid.lo_hz());
        assert!(slow.centers.len() < grid.centers.len());
    }

    #[test]
    fn live_grid_samples_each_iso_band_four_times_without_narrowing_it() {
        let params = SpectrumParams::default();
        assert_eq!(params.step_octaves, params.band_octaves / 4.);
        let reference = OctaveGrid::twelfth(48_000.);
        let live = OctaveGrid::new(params, 48_000.);
        assert_eq!(live.centers.len(), 4 * (reference.centers.len() - 1) + 1);
        assert_eq!(live.centers.len(), 481, "finer trace, same axis span");
        assert_eq!(live.centers[272], 1000.);
        assert!((live.lo_hz() - reference.lo_hz()).abs() < 1e-6);
        assert!((live.hi_hz() - reference.hi_hz()).abs() < 1e-6);
        // A point every quarter band still measures a full 1/12-octave
        // band: the sampling step never narrows the analysis filter.
        for index in [0, 68, 271, 272, 370, 480] {
            let (low, high) = live.band(index);
            assert!(
                (high / low - 2f64.powf(1. / 12.)).abs() < 1e-12,
                "band {index}: {low}..{high}"
            );
        }
        // The point on the boundary between the 1/12 bands 92 and 93 reads
        // a full band straddling it, where the 1/12 grid had two halves.
        let (low, high) = live.band(370);
        assert!((low - 4_000.).abs() < 1e-6, "{low}");
        assert!((high - 4_000. * 2f64.powf(1. / 12.)).abs() < 1e-6, "{high}");
    }

    #[test]
    fn power_prefix_integrates_bin_footprints_without_an_off_by_one() {
        let mut amplitudes = silence(16, 1); // 9 bins, 1 Hz apart for the test
        amplitudes[3] = 2.;
        let mut prefix = Vec::new();
        fill_power_prefix(&amplitudes, &mut prefix);
        // Bin 3's footprint is 2.5..3.5 Hz at its power of 4.
        assert_eq!(integrated_power(&prefix, &amplitudes, 1., 0.4), 0.);
        assert_eq!(integrated_power(&prefix, &amplitudes, 1., 2.5), 0.);
        assert!((integrated_power(&prefix, &amplitudes, 1., 3.) - 2.).abs() < 1e-12);
        assert!((integrated_power(&prefix, &amplitudes, 1., 3.5) - 4.).abs() < 1e-12);
        // The whole bin is behind any point above its footprint, which is
        // where the one-bin offset used to lose it.
        assert!((integrated_power(&prefix, &amplitudes, 1., 4.) - 4.).abs() < 1e-12);
        assert_eq!(integrated_power(&prefix, &amplitudes, 1., 100.), 4.);
        // The top of the transform clamps instead of indexing past the bins.
        assert_eq!(integrated_power(&prefix, &amplitudes, 1., f64::MAX), 4.);
    }

    #[test]
    fn tone_reads_its_amplitude_at_its_band_across_channels() {
        let grid = OctaveGrid::twelfth(48_000.);
        let head = header(1024, 48_000., 2);
        let per_channel = 1024 / 2 + 1;
        // A band that resolves the tone: at ~4 kHz the 1/12-octave band is
        // ~4.9 bins wide, so the Hann skirt sits entirely inside it and
        // ENBW normalization reads the tone's own level — the standard's
        // tone calibration. (Near band edges a tone legitimately shares
        // its skirt with the neighbors; that under-read is inherent to
        // fractional-octave power displays.)
        let band = 92; // exactly 4 kHz on the 1 kHz-anchored grid
        assert_eq!(grid.centers[band], 4000.);
        let params = SpectrumParams::default();
        let mut out = vec![SPECTRUM_FLOOR_DB; grid.centers.len()];
        let mut prefix = Vec::new();
        // The amplitude spectrum a Hann window makes of a 0.5-amplitude
        // bin-centered tone, on the second channel only: 0.5 at the peak
        // bin, half that one bin either side.
        let mut bins = silence(1024, 2);
        bins[per_channel + 84] = 0.25;
        bins[per_channel + 85] = 0.5;
        bins[per_channel + 86] = 0.25;
        project_spectrum(&bins, &head, &grid, &params, &mut prefix, &mut out);
        assert!((out[band] - (-6.0206)).abs() < 0.01, "{}", out[band]);
        // The neighboring bands' bins are silent: floor.
        assert_eq!(out[band - 1], SPECTRUM_FLOOR_DB);
        assert_eq!(out[band + 1], SPECTRUM_FLOOR_DB);
        // Channels combine as the maximum of band powers, never a sum.
        bins[84] = 0.25;
        bins[85] = 0.5;
        bins[86] = 0.25;
        project_spectrum(&bins, &head, &grid, &params, &mut prefix, &mut out);
        assert!((out[band] - (-6.0206)).abs() < 0.01, "{}", out[band]);
        // Full scale clamps at 0 dBFS; DC never reaches a band.
        bins[per_channel + 85] = 1.5;
        bins[0] = 1.;
        project_spectrum(&bins, &head, &grid, &params, &mut prefix, &mut out);
        assert_eq!(out[band], 0.);
        assert_eq!(out[0], SPECTRUM_FLOOR_DB);
    }

    #[test]
    fn broadband_power_accumulates_across_each_band() {
        // The standard's point: broadband energy must sum over the bins a
        // band covers. A flat bin spectrum at amplitude a reads
        // 10·log10(K·a²/ENBW) for a band covering K bins, so the top of the
        // axis — where a 1/12-octave band spans dozens of bins — sits
        // 10·log10(K) above a sub-resolution band at the bottom, instead of
        // the single-bin maximum the first cut displayed.
        let grid = OctaveGrid::twelfth(48_000.);
        let head = header(1024, 48_000., 1);
        let params = SpectrumParams::default();
        let mut bins = silence(1024, 1);
        for bin in bins.iter_mut().skip(1) {
            *bin = 0.1;
        }
        let mut out = vec![SPECTRUM_FLOOR_DB; grid.centers.len()];
        let mut prefix = Vec::new();
        project_spectrum(&bins, &head, &grid, &params, &mut prefix, &mut out);
        let bin_hz = 48_000. / 1024.;
        let (high_lo, high_hi) = grid.band(120);
        // Count the bins each extreme band covers with the same overlap
        // weights the projection uses: the top band over its own width,
        // the bottom band over the resolution bandwidth floored in —
        // clipped at the transform's usable span, so below the first
        // bin it covers less than the full window.
        let half = bin_hz / 2.;
        let overlap_of = |low: f64, high: f64| {
            (1..1025)
                .map(|bin| {
                    let bin_lo = bin as f64 * bin_hz - half;
                    (((bin_lo + bin_hz).min(high) - bin_lo.max(low)) / bin_hz).max(0.)
                })
                .sum::<f64>()
        };
        let (low_lo, low_hi) = grid.band(0);
        let center = grid.centers[0];
        let width = (low_hi - low_lo).max(params.enbw_bins * bin_hz);
        let k_low = overlap_of(center - width / 2., center + width / 2.);
        let k_high = overlap_of(high_lo, high_hi);
        let expected_low = 10. * (k_low * 0.1f64 * 0.1 / params.enbw_bins).log10();
        let expected_high = 10. * (k_high * 0.1f64 * 0.1 / params.enbw_bins).log10();
        assert!((out[0] as f64 - expected_low).abs() < 0.01, "{}", out[0]);
        assert!(
            (out[120] as f64 - expected_high).abs() < 0.05,
            "{}",
            out[120]
        );
        assert!(
            (f64::from(out[120] - out[0]) - 10. * (k_high / k_low).log10()).abs() < 0.06,
            "the top band accumulates 10·log10(k_high/k_low) = {} over the bottom: {}",
            10. * (k_high / k_low).log10(),
            out[120] - out[0]
        );
        // The accumulation must be FFT-size independent: a 2048 window of
        // the same density reads within a fraction of a dB.
        let head = header(2048, 48_000., 1);
        let mut bins = silence(2048, 1);
        for bin in bins.iter_mut().skip(1) {
            *bin = (0.1 / 2f64.sqrt()) as f32;
        }
        let mut out2048 = vec![SPECTRUM_FLOOR_DB; grid.centers.len()];
        project_spectrum(&bins, &head, &grid, &params, &mut prefix, &mut out2048);
        assert!(
            (out2048[120] - out[120]).abs() < 0.3,
            "{} vs {}",
            out2048[120],
            out[120]
        );
    }

    #[test]
    fn sub_resolution_bands_trace_the_resolution_bandwidth() {
        // A 16-point FFT at 48 kHz puts bins 3 kHz apart: every 1/12-octave
        // band is narrower than one bin, so each point integrates over the
        // transform's own resolution bandwidth (Hann ENBW, 4.5 kHz here)
        // centered on itself. The analysis filter's response then sweeps
        // continuously across a tone — a flat top over the points whose
        // window fully contains it, a shoulder rising and falling on either
        // side — instead of the nearest-bin staircase, where every point
        // below the resolution snaps to one bin and neighbors alias onto
        // long flat ledges.
        let grid = OctaveGrid::twelfth(48_000.);
        let head = header(16, 48_000., 1);
        let params = SpectrumParams::default();
        let mut bins = silence(16, 1);
        bins[1] = 1.; // 3000 Hz
        bins[2] = 0.1; // 6000 Hz
        let mut out = vec![SPECTRUM_FLOOR_DB; grid.centers.len()];
        let mut prefix = Vec::new();
        project_spectrum(&bins, &head, &grid, &params, &mut prefix, &mut out);
        let bin_level = |amplitude: f32| 10. * (f64::from(amplitude).powi(2) / 1.5).log10();
        let peak = grid
            .centers
            .iter()
            .position(|center| (*center - 3_000.).abs() < 200.)
            .expect("a point centered on the tone");
        // The tone reads its own ENBW band level where the window holds it.
        assert!(
            (out[peak] as f64 - bin_level(1.)).abs() < 0.05,
            "{}",
            out[peak]
        );
        // The old display aliased 20 Hz, 141 Hz and 1 kHz onto the tone's
        // bin as one flat ledge; the swept window separates them, rising
        // toward the tone with every step.
        assert!(
            out[0] < out[34] && out[34] < out[68] && out[68] < out[peak],
            "the rise is continuous: {:?}",
            [out[0], out[34], out[68], out[peak]]
        );
        // Past the tone the response rolls off the same way, through the
        // quieter 6 kHz bin's own shoulder, to the floor.
        let past = grid
            .centers
            .iter()
            .position(|center| (*center - 7_500.).abs() < 400.)
            .expect("a point past the 6 kHz bin");
        assert!(
            out[peak] > out[95] && out[95] > out[past] && out[past] > out[120],
            "the fall is continuous: {:?}",
            [out[95], out[past], out[120]]
        );
        // The silent top of the spectrum sits at the floor.
        assert_eq!(out[120], SPECTRUM_FLOOR_DB);
    }

    /// Use the same Hann window and transform as a running session.
    fn hann_tone_bins(fft_size: usize, sample_rate: f64, tone_hz: f64, amplitude: f64) -> Vec<f32> {
        let mut fft = moiren_engine::spectrum::SpectrumAnalysis::new(1, fft_size).unwrap();
        let frames: Vec<_> = (0..fft_size)
            .map(|n| {
                (amplitude * (std::f64::consts::TAU * tone_hz * n as f64 / sample_rate).sin())
                    as f32
            })
            .collect();
        let mut bins = vec![0.; fft.magnitudes_len()];
        fft.analyze(&frames, &mut bins).unwrap();
        bins
    }

    #[test]
    fn a_narrow_peak_on_a_band_boundary_keeps_its_crest() {
        let head = header(1024, 48_000., 1);
        let params = SpectrumParams::default();
        let reference = OctaveGrid::twelfth(48_000.);
        let live = OctaveGrid::new(params, 48_000.);
        assert_eq!(reference.centers[92], 4000.);
        // The shared edge of the 1/12 bands 92 and 93, at ~4.1 kHz. No FFT
        // bin center lands there, which is exactly the live case: a narrow
        // peak drifts across it.
        let boundary = reference.centers[92] * 2f64.powf(1. / 24.);
        let crest = |grid: &OctaveGrid, tone: f64| {
            let bins = hann_tone_bins(1024, 48_000., tone, 0.5);
            let mut out = vec![SPECTRUM_FLOOR_DB; grid.centers.len()];
            let mut prefix = Vec::new();
            project_spectrum(&bins, &head, grid, &params, &mut prefix, &mut out);
            out.iter().copied().fold(f32::MIN, f32::max)
        };
        let centered = crest(&reference, 4_000.);
        let split = crest(&reference, boundary);
        assert!(
            centered - split > 2.,
            "a boundary tone is split between the 1/12 bands: {centered} vs {split}"
        );
        // The live trace samples the same 1/12-octave filter every quarter
        // band, so a point sits on the boundary and holds the whole crest.
        // At the old 1/12 step this read the same ~2.6 dB sag, and the next
        // window flipped the peak onto the neighbor.
        let live_crest = crest(&live, boundary);
        assert!(
            live_crest > split + 2.,
            "the denser trace recovers the boundary crest: {live_crest} vs {split}"
        );
        assert!(
            live_crest > centered - 0.25,
            "the boundary crest matches a centered one: {live_crest} vs {centered}"
        );
        for offset in [-1, 1] {
            let moved = crest(&live, boundary * 2f64.powf(f64::from(offset) / 48.));
            assert!(
                moved > centered - 0.25,
                "a peak a quarter band off the boundary keeps its crest: {moved} vs {centered}"
            );
        }
    }

    #[test]
    fn view_defaults_are_instant_and_no_peak_line() {
        let options = SpectrumViewOptions::default();
        assert_eq!(options.smoothing, SpectrumSmoothing::Instant);
        assert_eq!(options.peak_hold, SpectrumPeakHold::Off);
        assert_eq!(SpectrumSmoothing::Instant.time_constant(), None);
        assert_eq!(
            SpectrumSmoothing::Light.time_constant(),
            Some(LIGHT_SMOOTHING)
        );
        assert_eq!(
            SpectrumSmoothing::Steady.time_constant(),
            Some(STEADY_SMOOTHING)
        );
        assert_eq!(
            SpectrumSmoothing::ALL,
            [
                SpectrumSmoothing::Instant,
                SpectrumSmoothing::Light,
                SpectrumSmoothing::Steady
            ]
        );
    }

    #[test]
    fn default_release_falls_thirty_db_per_second_and_caps_a_stalled_frame() {
        let mut points = [-6.0206];
        step_curve(
            &mut points,
            &[SPECTRUM_FLOOR_DB],
            SpectrumSmoothing::Instant,
            0.1,
        );
        assert!((points[0] - (-9.0206)).abs() < 1e-3, "{}", points[0]);
        // A stalled pump applies one capped span, not the whole outage.
        let mut stalled = [0.];
        step_curve(
            &mut stalled,
            &[SPECTRUM_FLOOR_DB],
            SpectrumSmoothing::Instant,
            4.,
        );
        assert!((stalled[0] - (-7.5)).abs() < 1e-3, "{}", stalled[0]);
    }

    #[test]
    fn smoothing_averages_power_over_wall_clock_not_frames() {
        let target = [0.];
        let mut one = [SPECTRUM_FLOOR_DB];
        step_curve(&mut one, &target, SpectrumSmoothing::Light, 0.1);
        let mut many = [SPECTRUM_FLOOR_DB];
        for _ in 0..10 {
            step_curve(&mut many, &target, SpectrumSmoothing::Light, 0.01);
        }
        assert!(
            (one[0] - many[0]).abs() < 1e-3,
            "one 100 ms frame and ten 10 ms frames must agree: {} vs {}",
            one[0],
            many[0]
        );
        // One Light time constant covers 1 - 1/e of the power step.
        let expected = 10. * (1. - std::f64::consts::E.recip()).log10();
        assert!(
            (f64::from(one[0]) - expected).abs() < 0.01,
            "{} vs {expected}",
            one[0]
        );
        // Steady averages over three times the constant, so it moves less.
        let mut steady = [SPECTRUM_FLOOR_DB];
        step_curve(&mut steady, &target, SpectrumSmoothing::Steady, 0.1);
        assert!(steady[0] < one[0], "{} vs {}", steady[0], one[0]);
        // Ten constants settle exactly on the target, so silence parks.
        let mut settled = [SPECTRUM_FLOOR_DB];
        for _ in 0..10 {
            step_curve(
                &mut settled,
                &target,
                SpectrumSmoothing::Light,
                LIGHT_SMOOTHING.as_secs_f32(),
            );
        }
        assert_eq!(settled[0], 0.);
    }

    #[test]
    fn peak_line_holds_then_releases_at_the_default_rate_and_parks() {
        let floor = SPECTRUM_FLOOR_DB;
        let targets = [floor];
        let curve = [floor];
        let mut peaks = [0.];
        let mut hold_left = [PEAK_HOLD.as_secs_f32()];
        // Inside the hold the line stays put and only the countdown moves.
        step_peaks(&mut peaks, &mut hold_left, &targets, &curve, 0.25);
        assert_eq!(peaks[0], 0.);
        assert!((hold_left[0] - 0.25).abs() < 1e-6);
        // Past the hold, only the excess time releases.
        step_peaks(&mut peaks, &mut hold_left, &targets, &curve, 0.35);
        assert!((peaks[0] - (-3.)).abs() < 1e-3, "{}", peaks[0]);
        assert_eq!(hold_left[0], 0.);
        for _ in 0..400 {
            step_peaks(&mut peaks, &mut hold_left, &targets, &curve, 0.033);
        }
        assert_eq!(
            peaks[0], floor,
            "the peak line must reach the floor, not animate forever"
        );
    }

    #[test]
    fn a_new_maximum_renews_the_hold_and_a_quieter_window_does_not() {
        let floor = SPECTRUM_FLOOR_DB;
        let mut peaks = [floor; 2];
        let mut hold_left = [0.; 2];
        observe_peaks(&mut peaks, &mut hold_left, &[-10., -20.]);
        assert_eq!(peaks, [-10., -20.]);
        assert_eq!(hold_left, [0.5, 0.5]);
        step_peaks(&mut peaks, &mut hold_left, &[floor; 2], &[floor; 2], 0.3);
        assert!((hold_left[0] - 0.2).abs() < 1e-6);
        observe_peaks(&mut peaks, &mut hold_left, &[-5., -25.]);
        assert_eq!(peaks, [-5., -20.]);
        assert!(
            (hold_left[0] - 0.5).abs() < 1e-6,
            "a louder point starts a fresh hold"
        );
        assert!(
            (hold_left[1] - 0.2).abs() < 1e-6,
            "a quieter point keeps its countdown"
        );
    }

    #[test]
    fn peak_line_never_sits_below_the_measurement_or_the_displayed_curve() {
        // A smoothed trace can sit above a quieter instant; the peak line
        // may not paint under it (no fake peak below the measurement).
        let mut peaks = [-6.];
        let mut hold_left = [0.];
        step_peaks(&mut peaks, &mut hold_left, &[-30.], &[-10.], 10.);
        assert_eq!(peaks[0], -10.);
        // A measurement louder than the held peak raises the line at once.
        let mut peaks = [-30.];
        let mut hold_left = [0.];
        step_peaks(&mut peaks, &mut hold_left, &[-3.], &[-30.], 10.);
        assert_eq!(peaks[0], -3.);
    }

    #[test]
    fn subscription_wakes_on_curve_changes_only_and_parks_at_the_floor() {
        let mut bus = Bus::new(BusConfig::default()).unwrap();
        let topic = bus
            .register_stream_block(
                "test/spectrum",
                BlockInit {
                    header: header(1024, 48_000., 2),
                    element: 0.,
                    capacity: 2 * 513,
                },
                4,
            )
            .unwrap();
        let subscriber = bus.subscribe(&topic, Default::default()).unwrap();
        let (control, mut host) = bus.create_host(1).unwrap();
        let key = control.new_binding().unwrap();
        let publisher = control.prepare(&topic, key).unwrap();
        let update = control.prepare_update(&[publisher.erase()]).unwrap();
        let operation = update.op_bindings(key).unwrap();
        drop(host.activate(update).unwrap());
        let mut subscription = SpectrumSubscription::unsubscribed(topic.clone());
        subscription.subscriber = Some(subscriber);

        let mut frame_start = 0;
        let mut publish = |bus: &mut Bus, tone: bool| {
            host.begin_block();
            {
                let mut scope = host.scope(&operation);
                let mut write = scope.try_write(&publisher.handle(), 2 * 513).unwrap();
                *write.header_mut() = SpectrumWindow {
                    timeline_epoch: 1,
                    frame_start,
                    frame_end: frame_start + 1024,
                    sample_rate: 48_000.,
                    fft_size: 1024,
                    channels: 2,
                };
                frame_start += 512;
                let bins = write.elements_mut();
                bins.fill(0.);
                if tone {
                    bins[20] = 0.25;
                    bins[21] = 0.5;
                    bins[22] = 0.25;
                }
                let _ = write.commit(2 * 513);
            }
            // Delivery is staged across pump passes: settle it.
            for _ in 0..16 {
                let report = bus.pump(PumpBudget {
                    topic_checks: 64,
                    deliveries: 16,
                    copy_bytes: 1 << 20,
                });
                if !report.has_pending {
                    break;
                }
            }
        };

        let mut now = Instant::now();
        // The first window lands: Waiting -> Live with a fresh curve wakes.
        publish(&mut bus, true);
        now += Duration::from_millis(20);
        assert!(subscription.poll(now), "the first curve wakes");
        assert_eq!(subscription.status, MeterStatus::Live);
        let curve_buffer = subscription
            .points
            .as_ref()
            .expect("the first curve")
            .as_ptr();
        // Republishing the same tone must not: the curve already says this,
        // even while the decay keeps the pump busy between windows.
        for index in 1..=24 {
            publish(&mut bus, true);
            now += Duration::from_millis(20);
            assert!(!subscription.poll(now), "an unchanged curve must not wake");
            assert_eq!(subscription.last_window, Some((1, 1024 + index * 512)));
        }
        assert!(!subscription.at_rest(), "a live tone is not at rest");
        assert_eq!(
            subscription.points.as_ref().expect("still live").as_ptr(),
            curve_buffer,
            "steady-state windows must reuse the curve buffer"
        );
        // The display sits at the tone's band level — the band is narrower
        // than the transform's resolution, so it integrates the resolution
        // bandwidth around the nearest live point, holding most of the
        // tone's skirt.
        let points = subscription.points.as_deref().unwrap();
        let targets = subscription.targets.as_deref().unwrap();
        assert_eq!(
            points, targets,
            "the release never parks above a steady target"
        );
        let peak = points
            .iter()
            .enumerate()
            .max_by(|left, right| left.1.total_cmp(right.1))
            .map(|(index, _)| index)
            .expect("a live curve has points");
        let tone_hz = 21. * 48_000. / 1024.;
        let peak_hz = subscription.grid.as_ref().expect("live grid").1.centers[peak];
        assert!(
            (peak_hz / tone_hz - 1.).abs() < 2f64.powf(1. / 12.) - 1.,
            "the crest sits on the tone: {peak_hz} vs {tone_hz}"
        );
        // Between windows the release only pulls a point toward its target,
        // which is already there: a steady tone must not sawtooth while the
        // pump keeps running with no fresh window.
        let settled = points.to_vec();
        subscription.advance(now + Duration::from_millis(10));
        assert_eq!(
            subscription.points.as_deref(),
            Some(settled.as_slice()),
            "a static window holds its reading between frames"
        );
        // Silence lifts the tone: that one change wakes, then the curve
        // falls at the release rate under a stream that keeps publishing
        // silence, and parks at the floor without waking again.
        publish(&mut bus, false);
        now += Duration::from_millis(20);
        assert!(subscription.poll(now), "the drop wakes once");
        let mut polls = 0;
        while !subscription.at_rest() {
            publish(&mut bus, false);
            now += Duration::from_millis(33);
            assert!(!subscription.poll(now), "the fall itself never wakes");
            polls += 1;
            assert!(polls < 400, "the curve must reach the floor");
        }
        // -6 dB to -96 dB at 30 dB/s is three seconds: ~91 polls of 33 ms.
        assert!((80..=100).contains(&polls), "{polls} polls to the floor");

        // The optional peak line: it appears only once enabled, reuses its
        // buffer, never sits under the measured curve, and still releases to
        // the floor so silence can come to rest.
        subscription.set_options(SpectrumViewOptions {
            peak_hold: SpectrumPeakHold::On,
            ..Default::default()
        });
        publish(&mut bus, true);
        now += Duration::from_millis(20);
        subscription.poll(now);
        let peaks = subscription.peaks.as_deref().expect("peak line on");
        let points = subscription.points.as_deref().expect("measured curve");
        assert!(
            peaks
                .iter()
                .zip(points)
                .all(|(peak, point)| *peak >= *point),
            "the peak line may not paint under the measured curve"
        );
        let peak_buffer = peaks.as_ptr();
        publish(&mut bus, true);
        now += Duration::from_millis(20);
        subscription.poll(now);
        assert_eq!(
            subscription.peaks.as_ref().expect("peak line on").as_ptr(),
            peak_buffer,
            "steady-state windows must reuse the peak buffer"
        );
        publish(&mut bus, false);
        now += Duration::from_millis(20);
        subscription.poll(now);
        let mut peak_polls = 0;
        while !subscription.at_rest() {
            publish(&mut bus, false);
            now += Duration::from_millis(33);
            subscription.poll(now);
            peak_polls += 1;
            assert!(peak_polls < 600, "the peak line must reach the floor");
        }
        assert!(
            subscription
                .peaks
                .as_deref()
                .expect("peak line on")
                .iter()
                .all(|peak| *peak <= SPECTRUM_FLOOR_DB),
            "a silent peak line must park at the floor"
        );
    }
}
