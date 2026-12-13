//! Static curve math for audio-node card thumbnails (design 18): the
//! peaking-EQ magnitude response, the dynamics static transfer, and the
//! samplers that turn either into plottable points. Pure functions over
//! engine settings — no UI types, no gpui — so painted thumbnails,
//! hit-testing, and tests share one source of truth.
//!
use crate::service::CompressorState;
use moiren_engine::processor::{
    EqSettings, Expander, ExpanderSettings, GateSettings, LimiterSettings,
};

/// Static input-to-output level transfer, in dB, for the compressor family.
///
/// This is the wet path only (`mix` = 1): attack, release, and hold shape
/// time, not the steady state. The detector level is the input plus the
/// input gain; [`reduction_db`] is subtracted from it; makeup and output
/// gains are applied last.
#[derive(Debug, Clone, Copy)]
pub struct DynamicsCurve {
    /// Detector threshold in dB.
    pub threshold_db: f64,
    /// Compression ratio; `f64::INFINITY` renders the limiter's ceiling.
    pub ratio: f64,
    /// Total knee width in dB, centered on the threshold.
    pub knee_db: f64,
    /// Pre-detector input gain in dB.
    pub input_gain_db: f64,
    /// Post-reduction makeup gain in dB.
    pub makeup_db: f64,
    /// Final output gain in dB.
    pub output_gain_db: f64,
    /// A hard gate jumps at threshold; an expander instead follows its knee.
    gate_range_db: Option<f64>,
    expander_range_db: Option<f64>,
}

impl DynamicsCurve {
    /// Static transfer of the app's compressor node. Mix is a crossfade, not
    /// a curve property, so the wet shape is what a thumbnail paints.
    pub fn compressor(state: &CompressorState) -> Self {
        Self {
            threshold_db: state.threshold_db,
            ratio: state.ratio,
            knee_db: state.knee_db,
            input_gain_db: state.input_gain_db,
            makeup_db: state.makeup_gain_db,
            output_gain_db: state.output_gain_db,
            gate_range_db: None,
            expander_range_db: None,
        }
    }

    /// Zero-attack peak ceiling: an infinite ratio holds every level above
    /// the threshold at the threshold, per `limiter.rs`. The input gain
    /// feeds the detector and the unity region below it, exactly as the
    /// kernel applies the gain before limiting.
    pub fn limiter(settings: &LimiterSettings) -> Self {
        Self {
            threshold_db: settings.threshold_db,
            ratio: f64::INFINITY,
            knee_db: 0.0,
            input_gain_db: settings.input_gain_db,
            makeup_db: 0.0,
            output_gain_db: 0.0,
            gate_range_db: None,
            expander_range_db: None,
        }
    }

    /// The closed gate applies range as attenuation. The open branch is unity.
    pub fn gate(settings: &GateSettings) -> Self {
        Self {
            threshold_db: settings.threshold_db,
            ratio: 1.0,
            knee_db: 0.0,
            input_gain_db: 0.0,
            makeup_db: 0.0,
            output_gain_db: 0.0,
            gate_range_db: Some(settings.range_db),
            expander_range_db: None,
        }
    }

    pub fn expander(settings: &ExpanderSettings) -> Self {
        Self {
            threshold_db: settings.threshold_db,
            ratio: settings.ratio,
            knee_db: settings.knee_db,
            input_gain_db: 0.,
            makeup_db: 0.,
            output_gain_db: 0.,
            gate_range_db: None,
            expander_range_db: Some(settings.range_db),
        }
    }

    /// Output level in dB for an input level in dB.
    pub fn transfer_db(&self, input_db: f64) -> f64 {
        if let Some(range_db) = self.expander_range_db {
            return input_db
                - Expander::target_reduction(
                    input_db,
                    self.threshold_db,
                    self.ratio,
                    self.knee_db,
                    range_db,
                );
        }
        if let Some(range_db) = self.gate_range_db {
            return if input_db < self.threshold_db {
                input_db + range_db
            } else {
                input_db
            };
        }
        let level_db = input_db + self.input_gain_db;
        let reduction = reduction_db(level_db, self.threshold_db, self.ratio, self.knee_db);
        input_db + self.input_gain_db - reduction + self.makeup_db + self.output_gain_db
    }

    pub fn input_threshold_db(&self) -> f64 {
        self.threshold_db - self.input_gain_db
    }

    /// The attenuation indicator a published reduction places on this
    /// curve: the threshold's input column, `measured_reduction_db` below
    /// the 1:1 line. The x is the threshold, not a measured input — the
    /// vertical distance to unity is the engine's own attenuation reading.
    ///
    /// This geometry works for every dynamics kind and through a
    /// sidechain: attenuation is what the engine publishes, while a
    /// detector level would belong to whichever signal fed the detector.
    /// Callers draw the point only when a fresh reading exists (never a
    /// substituted zero) and pin it to the plot's bottom edge when the
    /// attenuation runs past the axis.
    pub fn attenuation_point_db(&self, measured_reduction_db: f64) -> (f64, f64) {
        let input = self.input_threshold_db();
        (input, input - measured_reduction_db.max(0.0))
    }

    /// Share axes between the card and inspector. Leave only a little
    /// headroom over 0 dB so a limiter at unity still reads as a ceiling.
    pub fn plot_range(&self) -> (f64, f64) {
        let margin = if self.expander_range_db.is_some() {
            36.0
        } else {
            6.0
        };
        ((self.input_threshold_db() - margin).min(-60.0), 6.0)
    }

    pub fn plot_points(&self, min: f64, max: f64, samples: usize) -> Vec<(f64, f64)> {
        let threshold = self.input_threshold_db();
        if let Some(range_db) = self.gate_range_db {
            return vec![
                (min, min + range_db),
                (threshold, threshold + range_db),
                (threshold, threshold),
                (max, max),
            ];
        }
        let mut points = sample_curve_linear_x(|db| self.transfer_db(db), min, max, samples);
        for x in [
            threshold - self.knee_db / 2.0,
            threshold,
            threshold + self.knee_db / 2.0,
        ] {
            if x > min
                && x < max
                && let Err(index) = points.binary_search_by(|point| point.0.total_cmp(&x))
            {
                points.insert(index, (x, self.transfer_db(x)));
            }
        }
        points
    }
}

/// Detector-side gain reduction of the compressor family: Giannoulis /
/// Massberg / Reiss, JAES 2012, Eq. (4), mirrored from
/// `Compressor::target_reduction` (private to the engine crate); keep the
/// two in sync. Below the knee the reduction is zero; inside the knee a
/// quadratic in `level − threshold` makes value and slope continuous at
/// both edges; above it the reduction line has slope `1 − 1/ratio`.
fn reduction_db(level_db: f64, threshold_db: f64, ratio: f64, knee_db: f64) -> f64 {
    let above = level_db - threshold_db;
    let slope = 1.0 - 1.0 / ratio;
    if above <= -knee_db * 0.5 {
        0.0
    } else if knee_db > 0.0 && above < knee_db * 0.5 {
        slope * (above + knee_db * 0.5).powi(2) / (2.0 * knee_db)
    } else {
        slope * above
    }
}

/// What a card's curve thumbnail draws (design 18 B3): the EQ's magnitude
/// response over log frequency, or a dynamics transfer curve.
#[derive(Debug, Clone)]
pub enum CurveSpec {
    Eq {
        settings: EqSettings,
        sample_rate: f64,
    },
    Dynamics(DynamicsCurve),
    Ducker(moiren_engine::processor::DuckerSettings),
}

/// A stable display axis, not the sampled bins' extrema. A lower Nyquist
/// truncates the measured trace rather than stretching it across the plot.
pub const FREQUENCY_AXIS_HZ: (f64, f64) = (20., 20_000.);
pub const EQ_SPAN_DB: f64 = 24.;

/// Sample the same cascade in the inspector and on the card. A narrow
/// bell or notch can fit between log samples; include its exact center.
pub fn eq_response(settings: &EqSettings, rate: f64) -> Vec<(f64, f64)> {
    let (lo, hi) = FREQUENCY_AXIS_HZ;
    let mut points = sample_curve_log_x(|hz| settings.magnitude_db(rate, hz), lo, hi, 257);
    for band in &settings.bands {
        let hz = band.frequency_hz;
        if (lo..=hi).contains(&hz)
            && let Err(index) = points.binary_search_by(|p| p.0.total_cmp(&hz))
        {
            points.insert(index, (hz, settings.magnitude_db(rate, hz)));
        }
    }
    points
}

/// Samples `f` at `samples` geometrically spaced points from `x_min` to
/// `x_max` (both ends included, exactly, so callers can anchor axes).
/// Requires `0 < x_min <= x_max`; the EQ frequency response is the intended
/// use. Fewer than two samples yields zero points or the single start point.
pub fn sample_curve_log_x(
    f: impl Fn(f64) -> f64,
    x_min: f64,
    x_max: f64,
    samples: usize,
) -> Vec<(f64, f64)> {
    if samples == 0 {
        return Vec::new();
    }
    if samples == 1 {
        return vec![(x_min, f(x_min))];
    }
    let ratio = x_max / x_min;
    let span = (samples - 1) as f64;
    (0..samples)
        .map(|index| {
            let x = match index {
                0 => x_min,
                index if index + 1 == samples => x_max,
                index => x_min * ratio.powf(index as f64 / span),
            };
            (x, f(x))
        })
        .collect()
}

/// Samples `f` at `samples` evenly spaced points from `x_min` to `x_max`
/// (both ends included, exactly, so callers can anchor axes). Dynamics
/// transfer curves are the intended use. Fewer than two samples yields zero
/// points or the single start point.
pub fn sample_curve_linear_x(
    f: impl Fn(f64) -> f64,
    x_min: f64,
    x_max: f64,
    samples: usize,
) -> Vec<(f64, f64)> {
    if samples == 0 {
        return Vec::new();
    }
    if samples == 1 {
        return vec![(x_min, f(x_min))];
    }
    let span = (samples - 1) as f64;
    (0..samples)
        .map(|index| {
            let x = match index {
                0 => x_min,
                index if index + 1 == samples => x_max,
                index => x_min + (x_max - x_min) * (index as f64 / span),
            };
            (x, f(x))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hard_knee_compressor_matches_unity_and_ratio_lines() {
        let curve = DynamicsCurve::compressor(&CompressorState {
            threshold_db: -18.0,
            ratio: 4.0,
            knee_db: 0.0,
            input_gain_db: 0.0,
            makeup_gain_db: 0.0,
            output_gain_db: 0.0,
            ..Default::default()
        });
        // Below the threshold the transfer is the unity line.
        for input in [-60.0, -40.0, -20.0] {
            assert!((curve.transfer_db(input) - input).abs() < 1e-12, "{input}");
        }
        // Above it, threshold + (input - threshold) / ratio.
        for input in [0.0, 6.0, 22.0] {
            let expected = -18.0 + (input + 18.0) / 4.0;
            assert!(
                (curve.transfer_db(input) - expected).abs() < 1e-9,
                "{input}"
            );
        }
        // Continuous where the two lines meet.
        assert!((curve.transfer_db(-18.0) - (-18.0)).abs() < 1e-12);
        assert!((curve.transfer_db(-18.0 + 1e-6) - curve.transfer_db(-18.0 - 1e-6)).abs() < 1e-5);
    }

    #[test]
    fn soft_knee_keeps_value_and_slope_continuous_at_both_edges() {
        let curve = DynamicsCurve::compressor(&CompressorState {
            threshold_db: -18.0,
            ratio: 4.0,
            knee_db: 6.0,
            input_gain_db: 0.0,
            makeup_gain_db: 0.0,
            output_gain_db: 0.0,
            ..Default::default()
        });
        // Knee edges at threshold ± knee/2. The quadratic branch meets the
        // unity and compression lines within 1e-5 dB of each edge.
        for edge in [-21.0, -15.0] {
            let below = curve.transfer_db(edge - 1e-6);
            let at = curve.transfer_db(edge);
            let above = curve.transfer_db(edge + 1e-6);
            assert!((below - at).abs() < 1e-5, "value below {edge}");
            assert!((above - at).abs() < 1e-5, "value above {edge}");
        }
        // Slopes by central finite differences just inside and just outside
        // each edge: unity below, 1/ratio above, blended in between.
        let h = 1e-3;
        let slope = |x: f64| (curve.transfer_db(x + h) - curve.transfer_db(x - h)) / (2.0 * h);
        for (edge, inward) in [(-21.0, 0.01), (-15.0, -0.01)] {
            let inner = slope(edge + inward);
            let outer = slope(edge - inward);
            assert!((inner - outer).abs() < 0.05, "slope jump at {edge}");
        }
        // The quadratic branch at the threshold: reduction 0.75 * 3^2 / 12.
        assert!((curve.transfer_db(-18.0) - (-18.5625)).abs() < 1e-9);
    }

    #[test]
    fn input_gain_feeds_the_detector_before_the_threshold() {
        let curve = DynamicsCurve::compressor(&CompressorState {
            input_gain_db: 6.0,
            threshold_db: -18.0,
            ratio: 4.0,
            knee_db: 0.0,
            ..Default::default()
        });
        // -20 dB plus 6 dB of input gain lands 4 dB above the threshold.
        let expected = -14.0 - 0.75 * 4.0;
        assert!((curve.transfer_db(-20.0) - expected).abs() < 1e-9);
    }

    #[test]
    fn gains_apply_last_and_ratio_one_is_transparent() {
        let curve = DynamicsCurve::compressor(&CompressorState {
            ratio: 1.0,
            input_gain_db: 2.0,
            makeup_gain_db: 3.0,
            output_gain_db: -1.0,
            ..Default::default()
        });
        for input in [-60.0, -18.0, 0.0] {
            assert!(
                (curve.transfer_db(input) - (input + 4.0)).abs() < 1e-9,
                "{input}"
            );
        }
    }

    #[test]
    fn gate_applies_range_as_attenuation_and_draws_a_jump_at_threshold() {
        let curve = DynamicsCurve::gate(&GateSettings {
            threshold_db: -40.0,
            range_db: -80.0,
            ..Default::default()
        });
        assert_eq!(curve.transfer_db(-60.0), -140.0);
        assert_eq!(curve.transfer_db(-40.5), -120.5);
        assert_eq!(curve.transfer_db(-40.0), -40.0);
        let (min, max) = curve.plot_range();
        // The closed branch sits far below the plot's floor and the curve
        // jumps at the threshold; the shared plot's segment clipper
        // (`plot::curve`) is what keeps that branch off the frame, so the
        // polyline itself must carry both sides of the jump.
        assert_eq!(
            curve.plot_points(min, max, 64),
            vec![
                (min, min - 80.0),
                (-40.0, -120.0),
                (-40.0, -40.0),
                (max, max),
            ]
        );
    }

    #[test]
    fn limiter_holds_the_ceiling_and_passes_below() {
        let curve = DynamicsCurve::limiter(&LimiterSettings {
            threshold_db: -6.0,
            ..Default::default()
        });
        for input in [-60.0, -12.0, -6.0] {
            assert!((curve.transfer_db(input) - input).abs() < 1e-9, "{input}");
        }
        for input in [-3.0, 0.0, 10.0] {
            assert!((curve.transfer_db(input) - (-6.0)).abs() < 0.1, "{input}");
        }
        // Input gain feeds the detector and the unity region, as limiter.rs
        // applies the gain before limiting.
        let boosted = DynamicsCurve::limiter(&LimiterSettings {
            threshold_db: -1.0,
            input_gain_db: 6.0,
            ..Default::default()
        });
        assert!((boosted.transfer_db(-10.0) - (-4.0)).abs() < 1e-9);
        assert!((boosted.transfer_db(0.0) - (-1.0)).abs() < 0.1);
    }

    #[test]
    fn log_sampler_is_geometric_with_exact_endpoints() {
        let points = sample_curve_log_x(|x| 2.0 * x, 20.0, 20_000.0, 5);
        assert_eq!(points.len(), 5);
        assert_eq!(points[0].0, 20.0);
        assert_eq!(points[4].0, 20_000.0);
        let step = points[1].0 / points[0].0;
        for window in points.windows(2) {
            let ratio = window[1].0 / window[0].0;
            assert!((ratio - step).abs() <= 1e-9 * step, "{ratio} vs {step}");
        }
        for (x, y) in &points {
            assert!((y - 2.0 * x).abs() < 1e-9);
        }
    }

    #[test]
    fn linear_sampler_is_even_with_exact_endpoints() {
        let points = sample_curve_linear_x(|x| x * x, -60.0, 0.0, 7);
        assert_eq!(points.len(), 7);
        assert_eq!(points[0].0, -60.0);
        assert_eq!(points[6].0, 0.0);
        let step = points[1].0 - points[0].0;
        for window in points.windows(2) {
            assert!((window[1].0 - window[0].0 - step).abs() < 1e-9);
        }
        for (x, y) in &points {
            assert!((y - x * x).abs() < 1e-9);
        }
    }

    #[test]
    fn samplers_handle_degenerate_sample_counts() {
        assert!(sample_curve_log_x(|x| x, 20.0, 20_000.0, 0).is_empty());
        assert!(sample_curve_linear_x(|x| x, -60.0, 0.0, 0).is_empty());
        let single = sample_curve_log_x(|x| x + 1.0, 20.0, 20_000.0, 1);
        assert_eq!(single, vec![(20.0, 21.0)]);
        let single = sample_curve_linear_x(|x| x + 1.0, -60.0, 0.0, 1);
        assert_eq!(single, vec![(-60.0, -59.0)]);
    }

    /// The indicator hangs below the 1:1 line at the threshold column by
    /// exactly the published attenuation — never at an inferred input.
    #[test]
    fn the_attenuation_indicator_sits_one_reduction_below_unity_at_the_threshold() {
        let curve = DynamicsCurve::compressor(&CompressorState {
            threshold_db: -18.0,
            ratio: 4.0,
            knee_db: 0.0,
            ..Default::default()
        });
        let (input, output) = curve.attenuation_point_db(6.0);
        assert_eq!(input, -18.0, "the threshold column, not a measured input");
        assert_eq!(output, -24.0, "unity at the threshold minus 6 dB");
        assert!((input - output - 6.0).abs() < 1e-12);
    }

    /// Input gain moves the threshold column; the vertical distance stays
    /// the measured reduction, so makeup and output gain never shift it.
    #[test]
    fn attenuation_geometry_follows_the_threshold_and_the_reading_only() {
        let curve = DynamicsCurve::compressor(&CompressorState {
            threshold_db: -18.0,
            ratio: 4.0,
            knee_db: 0.0,
            input_gain_db: 6.0,
            makeup_gain_db: 3.0,
            ..Default::default()
        });
        let (input, output) = curve.attenuation_point_db(6.0);
        assert_eq!(input, -24.0, "threshold minus input gain");
        assert_eq!(output, -30.0);
        assert!((input - output - 6.0).abs() < 1e-12);
    }

    #[test]
    fn a_limiter_indicator_uses_the_same_threshold_column() {
        let curve = DynamicsCurve::limiter(&LimiterSettings {
            threshold_db: -6.0,
            ..Default::default()
        });
        assert_eq!(curve.attenuation_point_db(3.0), (-6.0, -9.0));
    }

    /// The gate's reduction is attenuation like any other kind's, so the
    /// indicator covers it instead of needing a detector level.
    #[test]
    fn a_closed_gates_reduction_is_expressed_as_depth_below_unity() {
        let curve = DynamicsCurve::gate(&GateSettings {
            threshold_db: -40.0,
            range_db: -80.0,
            ..Default::default()
        });
        let (input, output) = curve.attenuation_point_db(80.0);
        assert_eq!(input, -40.0);
        assert_eq!(output, -120.0);
        assert!((input - output - 80.0).abs() < 1e-12);
    }

    #[test]
    fn a_negative_reading_never_raises_the_indicator_above_unity() {
        let curve = DynamicsCurve::compressor(&CompressorState {
            threshold_db: -18.0,
            ratio: 0.5,
            ..Default::default()
        });
        let (input, output) = curve.attenuation_point_db(-3.0);
        assert_eq!(input, output, "no negative attenuation is invented");
    }
}
