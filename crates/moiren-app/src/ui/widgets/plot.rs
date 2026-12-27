//! One plotting language for the graph's data surfaces.
//!
//! The analyzer body, the dynamics transfer thumbnails and the inspector
//! curve are the same instrument seen at different sizes: a rounded
//! [`theme::surface::CANVAS`] plate, clipped to its frame, ruled by hairlines,
//! one tinted curve and — where a real observation identifies it — a work
//! point riding that curve. This module owns those primitives so the
//! surfaces cannot drift apart in color, stroke weight, clipping or dot
//! geometry. It paints in window space only: callers project their layout
//! rects and map their domain values, and keep text shaping at the call
//! site (the canvas shaping cache lives with the card painters).

use gpui_kit::{
    BorderStyle, Bounds, ContentMask, Hsla, PaintQuad, PathBuilder, Pixels, Window, point, px, size,
};

use crate::ui::theme;

/// A plot's frame in window space. Constructed from an already-projected
/// rect; an empty rect yields no plot, so painters can bail out once.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Plot {
    bounds: Bounds<Pixels>,
}

/// How [`Plot`] maps a domain value onto its horizontal edge:
/// [`XAxis::Linear`] for an index / level axis, [`XAxis::Log`] for a
/// frequency axis (20 Hz .. 20 kHz, FFT bands).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum XAxis {
    Linear,
    Log,
}

/// A plot's full domain in one value: the horizontal mapping plus both
/// ranges. Kept together so a curve and its fill can never disagree about
/// which axis or span they were drawn on.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Domain {
    pub x: XAxis,
    pub x_range: (f64, f64),
    /// Minimum at the bottom edge, maximum at the top.
    pub y_range: (f64, f64),
}

impl Domain {
    pub(crate) fn new(x: XAxis, x_range: (f64, f64), y_range: (f64, f64)) -> Self {
        Self {
            x,
            x_range,
            y_range,
        }
    }
}

impl Plot {
    pub(crate) fn new(bounds: Bounds<Pixels>) -> Option<Self> {
        (bounds.size.width > px(0.) && bounds.size.height > px(0.)).then_some(Self { bounds })
    }

    pub(crate) fn bounds(&self) -> Bounds<Pixels> {
        self.bounds
    }

    pub(crate) fn left(&self) -> f32 {
        f32::from(self.bounds.origin.x)
    }

    pub(crate) fn top(&self) -> f32 {
        f32::from(self.bounds.origin.y)
    }

    pub(crate) fn width(&self) -> f32 {
        f32::from(self.bounds.size.width)
    }

    pub(crate) fn height(&self) -> f32 {
        f32::from(self.bounds.size.height)
    }

    /// Linear horizontal mapping, clamped to the plot's edges.
    pub(crate) fn x_of(&self, value: f64, min: f64, max: f64) -> f32 {
        let span = max - min;
        let fraction = if span <= 0. {
            0.
        } else {
            ((value - min) / span).clamp(0., 1.) as f32
        };
        self.left() + fraction * self.width()
    }

    /// Logarithmic horizontal mapping, clamped to the plot's edges. A
    /// non-positive range or value falls back to the left edge.
    pub(crate) fn x_of_log(&self, value: f64, min: f64, max: f64) -> f32 {
        if min <= 0. || max <= min || value <= 0. {
            return self.left();
        }
        let fraction = ((value.ln() - min.ln()) / (max.ln() - min.ln())).clamp(0., 1.) as f32;
        self.left() + fraction * self.width()
    }

    /// Vertical mapping with `min` at the bottom edge and `max` at the top.
    /// Deliberately unclamped: curve segments outside the frame are clipped
    /// by [`curve`] and the content mask, not flattened onto an
    /// edge that would claim a level the data never had.
    pub(crate) fn y_of(&self, value: f64, min: f64, max: f64) -> f32 {
        let span = max - min;
        let fraction = if span <= 0. {
            1.
        } else {
            ((value - min) / span) as f32
        };
        self.top() + (1. - fraction) * self.height()
    }

    fn at(&self, x: f64, y: f64, domain: Domain) -> (f32, f32) {
        let x = match domain.x {
            XAxis::Linear => self.x_of(x, domain.x_range.0, domain.x_range.1),
            XAxis::Log => self.x_of_log(x, domain.x_range.0, domain.x_range.1),
        };
        (x, self.y_of(y, domain.y_range.0, domain.y_range.1))
    }
}

/// The plot plate every data surface shares.
pub(crate) fn background(plot: &Plot, radius: f32, window: &mut Window) {
    window.paint_quad(PaintQuad {
        bounds: plot.bounds(),
        corner_radii: radius.into(),
        background: theme::surface::CANVAS.into(),
        border_widths: 0f32.into(),
        border_color: theme::surface::TRANSPARENT,
        border_style: BorderStyle::default(),
    });
}

/// Run `paint` with the plot's frame as the content mask, so grid, curve
/// and work point cannot bleed past the plate (the stroke's half width
/// included).
pub(crate) fn clip<R>(plot: &Plot, window: &mut Window, paint: impl FnOnce(&mut Window) -> R) -> R {
    window.with_content_mask(
        Some(ContentMask {
            bounds: plot.bounds,
        }),
        paint,
    )
}

fn line(from: (f32, f32), to: (f32, f32), color: Hsla, stroke: f32, window: &mut Window) {
    let mut builder = PathBuilder::stroke(px(stroke));
    builder.move_to(point(px(from.0), px(from.1)));
    builder.line_to(point(px(to.0), px(to.1)));
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

/// A horizontal rule spanning the plot; `y` is a window coordinate from
/// [`Plot::y_of`].
pub(crate) fn hline(plot: &Plot, y: f32, color: Hsla, stroke: f32, window: &mut Window) {
    line(
        (plot.left(), y),
        (plot.left() + plot.width(), y),
        color,
        stroke,
        window,
    );
}

/// A vertical rule spanning the plot; `x` is a window coordinate from
/// [`Plot::x_of`] / [`Plot::x_of_log`].
pub(crate) fn vline(plot: &Plot, x: f32, color: Hsla, stroke: f32, window: &mut Window) {
    line(
        (x, plot.top()),
        (x, plot.top() + plot.height()),
        color,
        stroke,
        window,
    );
}

/// A straight reference rule between two window points (the dynamics
/// family's unity line).
pub(crate) fn reference(
    from: (f32, f32),
    to: (f32, f32),
    color: Hsla,
    stroke: f32,
    window: &mut Window,
) {
    line(from, to, color, stroke, window);
}

/// One polyline through `(x, y)` domain points, with each segment clipped
/// to the plot's vertical range so an out-of-frame transfer (a closed
/// gate's range) never paints a misscaled stroke outside the curve.
pub(crate) fn curve(
    plot: &Plot,
    points: impl IntoIterator<Item = (f64, f64)>,
    domain: Domain,
    color: Hsla,
    width: f32,
    window: &mut Window,
) {
    let mut builder = PathBuilder::stroke(px(width));
    let mut previous: Option<(f64, f64)> = None;
    let mut last = None;
    for next in points {
        let Some(from) = previous.replace(next) else {
            continue;
        };
        let Some((start, end)) = clip_segment(from, next, domain.y_range.0, domain.y_range.1)
        else {
            continue;
        };
        if last != Some(start) {
            let (x, y) = plot.at(start.0, start.1, domain);
            builder.move_to(point(px(x), px(y)));
        }
        let (x, y) = plot.at(end.0, end.1, domain);
        builder.line_to(point(px(x), px(y)));
        last = Some(end);
    }
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

/// Fill the area between a polyline and a horizontal baseline (e.g. 0 dB for an
/// EQ band), clamping out-of-frame vertices to the plot's vertical span so the
/// polygon stays closed inside the clip rect.
pub(crate) fn curve_fill(
    plot: &Plot,
    points: impl IntoIterator<Item = (f64, f64)>,
    domain: Domain,
    baseline_y: f64,
    color: Hsla,
    window: &mut Window,
) {
    let base = px(plot.y_of(
        baseline_y.clamp(domain.y_range.0, domain.y_range.1),
        domain.y_range.0,
        domain.y_range.1,
    ));
    let mut builder = PathBuilder::fill();
    let mut last_x = None;
    for (x, y) in points {
        let clamped_y = y.clamp(domain.y_range.0, domain.y_range.1);
        let (px_x, px_y) = plot.at(x, clamped_y, domain);
        if last_x.is_none() {
            builder.move_to(point(px(px_x), base));
        }
        builder.line_to(point(px(px_x), px(px_y)));
        last_x = Some(px(px_x));
    }
    if let Some(end_x) = last_x {
        builder.line_to(point(end_x, base));
        builder.close();
        if let Ok(path) = builder.build() {
            window.paint_path(path, color);
        }
    }
}

/// Major rules at powers of ten; minor rules at each integer subdivision.
pub(crate) fn frequency_grid(plot: &Plot, (lo, hi): (f64, f64), stroke: f32, window: &mut Window) {
    for decade in lo.log10().floor() as i32..=hi.log10().floor() as i32 {
        let base = 10f64.powi(decade);
        for step in 1..=9 {
            let hz = base * f64::from(step);
            if (lo..=hi).contains(&hz) {
                let color = if step == 1 {
                    theme::border::STRONG
                } else {
                    theme::border::HAIRLINE
                };
                vline(plot, plot.x_of_log(hz, lo, hi), color, stroke, window);
            }
        }
    }
}

/// Resampling density of the spectrum trace: one sample per this many logical
/// pixels of plot width. The knots are uniform in log-frequency, so the
/// screen distance between two of them is width / knots.
const SPECTRUM_SAMPLE_PX: f32 = 1.25;
/// A knot is never split into more spans than this: the cubic between two
/// measured bands cannot carry detail a finer split would invent.
const SPECTRUM_MAX_SAMPLES_PER_KNOT: usize = 8;
/// One trace never exceeds this many samples, so an oversized window cannot
/// grow the per-frame path without bound.
const SPECTRUM_MAX_SAMPLES: usize = 4_096;

/// The spectrum's own stroke weight: a step lighter than the response curves
/// it sits behind (1.25 px at 1× zoom), and never below three quarters of a
/// pixel, so a zoomed-out card still draws a line rather than a dotted smear.
fn spectrum_width(scale: f32) -> f32 {
    (1.25 * scale).max(0.75)
}

/// One band's plotted level, clamped into the display range. A non-finite
/// sample is a missing band, not a coordinate: it reads as the floor rather
/// than poisoning the path handed to the tessellator.
fn spectrum_level(db: f32, floor: f64) -> f64 {
    let level = f64::from(db);
    if level.is_finite() {
        level.clamp(floor, 0.)
    } else {
        floor
    }
}

/// How many samples each measured knot is split into for this frame. The
/// trace follows the plate's pixel width, not a fixed knot count, so a wide
/// card gets a smooth curve and a thumbnail stays cheap; the subdivision and
/// total-sample caps keep a very wide plot from turning the per-frame path
/// into unbounded work.
fn spectrum_samples_per_knot(width: f32, knots: usize) -> usize {
    let knots = knots.max(1);
    let px_per_knot = width.max(0.) / knots as f32;
    let wanted = (px_per_knot / SPECTRUM_SAMPLE_PX).ceil() as usize;
    // At normal inspector width there are about two real knots per pixel.
    // Still sample a midpoint to round steep shoulders; a t=0-only path
    // would silently turn the live spectrum back into straight segments.
    let minimum = if px_per_knot >= 0.33 { 2 } else { 1 };
    let capped = wanted.clamp(minimum, SPECTRUM_MAX_SAMPLES_PER_KNOT);
    capped.min((SPECTRUM_MAX_SAMPLES.saturating_sub(1) / knots).max(1))
}

/// The shape-preserving tangent at one knot, in dB per knot. Interior knots
/// take a zero tangent at a local extremum or a flat run and the harmonic
/// mean of the two secants otherwise; both ends take their one-sided secant.
/// The harmonic mean is never more than twice the smaller secant, so every
/// end tangent stays inside the Fritsch–Carlson monotonicity region: a cubic
/// through the knots cannot rise above or dip below either neighbour, which
/// keeps spikes and plateaus exactly where the measurement put them and
/// never invents a peak between bands.
fn spectrum_tangent(points: &[f32], floor: f64, index: usize) -> f64 {
    let level = |at: usize| spectrum_level(points[at], floor);
    let last = points.len() - 1;
    if index == 0 {
        return level(1) - level(0);
    }
    if index == last {
        return level(last) - level(last - 1);
    }
    let rising = level(index) - level(index - 1);
    let falling = level(index + 1) - level(index);
    let sum = rising + falling;
    if rising * falling <= 0. || sum == 0. {
        return 0.;
    }
    2. * rising * falling / sum
}

/// One spectrum trace, sampled from a shape-preserving cubic in
/// log-frequency. Each item is `(ln_hz, dB)`; every measured knot is a sample
/// (`t = 0` of its segment, plus the final knot), so the curve passes through
/// the observation instead of approximating it away.
struct SpectrumTrace<'a> {
    points: &'a [f32],
    origin: f64,
    step: f64,
    floor: f64,
    per_knot: usize,
    segment: usize,
    sample: usize,
    finished: bool,
}

impl<'a> SpectrumTrace<'a> {
    fn new(points: &'a [f32], origin: f64, step: f64, floor: f64, per_knot: usize) -> Self {
        debug_assert!(points.len() >= 2 && step > 0. && per_knot > 0);
        Self {
            points,
            origin,
            step,
            floor,
            per_knot,
            segment: 0,
            sample: 0,
            finished: false,
        }
    }

    fn level(&self, index: usize) -> f64 {
        spectrum_level(self.points[index], self.floor)
    }

    fn hermite(&self, segment: usize, t: f64) -> f64 {
        let start = self.level(segment);
        let end = self.level(segment + 1);
        if t == 0. || start == end {
            return start;
        }
        let start_slope = spectrum_tangent(self.points, self.floor, segment);
        let end_slope = spectrum_tangent(self.points, self.floor, segment + 1);
        let t2 = t * t;
        let t3 = t2 * t;
        (2. * t3 - 3. * t2 + 1.) * start
            + (t3 - 2. * t2 + t) * start_slope
            + (-2. * t3 + 3. * t2) * end
            + (t3 - t2) * end_slope
    }
}

impl Iterator for SpectrumTrace<'_> {
    type Item = (f64, f64);

    fn next(&mut self) -> Option<(f64, f64)> {
        let last = self.points.len() - 1;
        if self.finished {
            return None;
        }
        if self.segment >= last {
            self.finished = true;
            return Some((self.origin + last as f64 * self.step, self.level(last)));
        }
        let t = self.sample as f64 / self.per_knot as f64;
        let x = self.origin + (self.segment as f64 + t) * self.step;
        let y = self.hermite(self.segment, t);
        self.sample += 1;
        if self.sample == self.per_knot {
            self.sample = 0;
            self.segment += 1;
        }
        Some((x, y))
    }
}

/// The fill and outline share every projected vertex. Split the outline at
/// silent spans: the floor is a clip boundary, not a measured signal.
pub(crate) fn spectrum(
    plot: &Plot,
    axis: (f64, f64),
    data: crate::ui::monitoring::SpectrumCurve<'_>,
    tint: Hsla,
    scale: f32,
    window: &mut Window,
) {
    if let Some(peaks) = data.peaks {
        spectrum_trace(
            plot,
            axis,
            crate::ui::monitoring::SpectrumCurve {
                points: peaks,
                peaks: None,
                ..data
            },
            tint.opacity(0.65),
            scale,
            false,
            window,
        );
    }
    spectrum_trace(plot, axis, data, tint, scale, true, window);
}

fn spectrum_trace(
    plot: &Plot,
    axis: (f64, f64),
    data: crate::ui::monitoring::SpectrumCurve<'_>,
    tint: Hsla,
    scale: f32,
    filled: bool,
    window: &mut Window,
) {
    use crate::ui::monitoring::SPECTRUM_FLOOR_DB as FLOOR;
    let count = data.points.len();
    if count < 2
        || ![data.lo_hz, data.hi_hz, axis.0, axis.1]
            .into_iter()
            .all(f64::is_finite)
        || data.lo_hz <= 0.
        || data.hi_hz <= data.lo_hz
        || axis.0 <= 0.
        || axis.1 <= axis.0
    {
        return;
    }
    // Every band is missing: an idle analyzer would otherwise paint a filled
    // floor-to-floor polygon and a line along the bottom of the plate.
    if !data.points.iter().any(|db| db.is_finite() && *db > FLOOR) {
        return;
    }
    let floor = f64::from(FLOOR);
    let origin = data.lo_hz.ln();
    let step = (data.hi_hz.ln() - origin) / (count - 1) as f64;
    let domain = Domain::new(XAxis::Linear, (axis.0.ln(), axis.1.ln()), (floor, 0.));
    let per_knot = spectrum_samples_per_knot(plot.width(), count - 1);
    let trace = SpectrumTrace::new(data.points, origin, step, floor, per_knot);
    let mut fill = filled.then(PathBuilder::fill);
    let mut line = PathBuilder::stroke(px(if filled {
        spectrum_width(scale)
    } else {
        scale.max(0.75)
    }));
    let bottom = px(plot.y_of(floor, floor, 0.));
    let mut previous = None;
    for (hz, db) in trace {
        let (x, y) = plot.at(hz, db, domain);
        let current = point(px(x), px(y));
        let above = db > floor;
        if let Some((last, was_above)) = previous {
            if was_above || above {
                if !was_above {
                    line.move_to(last);
                }
                line.line_to(current);
            }
        } else {
            if let Some(fill) = &mut fill {
                fill.move_to(point(current.x, bottom));
            }
            line.move_to(current);
        }
        if let Some(fill) = &mut fill {
            fill.line_to(current);
        }
        previous = Some((current, above));
    }
    if let (Some(mut fill), Some((last, _))) = (fill, previous) {
        fill.line_to(point(last.x, bottom));
        fill.close();
        if let Ok(path) = fill.build() {
            window.paint_path(path, theme::halo(tint));
        }
    }
    if let Ok(path) = line.build() {
        window.paint_path(path, tint);
    }
}

/// The one curve weight: 1.5 px at 1× zoom, in the surface's own tint.
pub(crate) fn curve_width(scale: f32) -> f32 {
    1.5 * scale
}

/// The operating point: an opaque tinted disc ringed by a soft halo, with
/// the plate color at its center so it reads as a node sitting on the
/// curve rather than a blob of the curve's own ink. `scale` is the zoom
/// the surrounding plot is painted at.
pub(crate) fn work_point(center: (f32, f32), tint: Hsla, scale: f32, window: &mut Window) {
    let radius = 3.2 * scale;
    disc(center, radius + 2.4 * scale, theme::halo(tint), window);
    disc(center, radius, tint, window);
    disc(center, radius * 0.42, theme::surface::CANVAS, window);
}

fn disc(center: (f32, f32), radius: f32, color: Hsla, window: &mut Window) {
    window.paint_quad(PaintQuad {
        bounds: Bounds::new(
            point(px(center.0 - radius), px(center.1 - radius)),
            size(px(radius * 2.), px(radius * 2.)),
        ),
        corner_radii: radius.into(),
        background: color.into(),
        border_widths: 0f32.into(),
        border_color: theme::surface::TRANSPARENT,
        border_style: BorderStyle::default(),
    });
}

/// Intersect a segment with the horizontal bounds instead of moving an
/// out-of-range sample onto a false ceiling or floor. Returns `None` when
/// the whole segment lies outside.
pub(crate) fn clip_segment(
    a: (f64, f64),
    b: (f64, f64),
    min: f64,
    max: f64,
) -> Option<((f64, f64), (f64, f64))> {
    if a.1.max(b.1) < min || a.1.min(b.1) > max {
        return None;
    }
    let clip = |point: (f64, f64)| {
        let y = point.1.clamp(min, max);
        if y == point.1 {
            point
        } else {
            (a.0 + (b.0 - a.0) * ((y - a.1) / (b.1 - a.1)), y)
        }
    };
    Some((clip(a), clip(b)))
}

#[cfg(test)]
mod tests {
    // Not `use super::*`: import the units under test by name (the crate
    // guide's plain-`#[test]` rule).
    use super::{
        Domain, Plot, SPECTRUM_MAX_SAMPLES, SpectrumTrace, XAxis, clip_segment, curve_width,
        spectrum_level, spectrum_samples_per_knot, spectrum_width,
    };
    use gpui_kit::{Bounds, point, px, size};

    fn plot() -> Plot {
        Plot::new(Bounds::new(
            point(px(10.), px(20.)),
            size(px(200.), px(100.)),
        ))
        .expect("a non-empty rect is a plot")
    }

    #[test]
    fn linear_axes_map_edges_and_midpoints() {
        let plot = plot();
        assert_eq!(plot.x_of(-60., -60., 6.), 10.);
        assert_eq!(plot.x_of(6., -60., 6.), 210.);
        assert!((plot.x_of(-27., -60., 6.) - 110.).abs() < 1e-4);
        // y is bottom-up: the range minimum sits on the lower edge.
        assert_eq!(plot.y_of(-60., -60., 0.), 120.);
        assert_eq!(plot.y_of(0., -60., 0.), 20.);
        assert!((plot.y_of(-30., -60., 0.) - 70.).abs() < 1e-4);
    }

    #[test]
    fn log_axis_maps_decades_geometrically() {
        let plot = plot();
        assert_eq!(plot.x_of_log(20., 20., 20_000.), 10.);
        assert_eq!(plot.x_of_log(20_000., 20., 20_000.), 210.);
        // Three decades span the width: 2 kHz is two of them in.
        assert!((plot.x_of_log(2_000., 20., 20_000.) - (10. + 200. * 2. / 3.)).abs() < 1e-3);
        // Out-of-range and degenerate inputs stay on the plate's edge.
        assert_eq!(plot.x_of_log(10., 20., 20_000.), 10.);
        assert_eq!(plot.x_of_log(40_000., 20., 20_000.), 210.);
        assert_eq!(plot.x_of_log(20., 0., 20_000.), 10.);
    }

    #[test]
    fn x_axis_choice_matches_the_mapping_helpers() {
        let plot = plot();
        let log = plot.at(
            2_000.,
            0.,
            Domain::new(XAxis::Log, (20., 20_000.), (-24., 24.)),
        );
        assert!((log.0 - (10. + 200. * 2. / 3.)).abs() < 1e-3);
        let linear = plot.at(
            2_000.,
            0.,
            Domain::new(XAxis::Linear, (0., 4_000.), (-24., 24.)),
        );
        assert!((linear.0 - 110.).abs() < 1e-4);
    }

    #[test]
    fn out_of_range_segments_are_intersected_not_flattened() {
        // A segment crossing the floor enters at the floor and keeps its
        // slope; a segment wholly outside paints nothing.
        assert_eq!(
            clip_segment((-50., -70.), (-30., -50.), -60., 6.),
            Some(((-40., -60.), (-30., -50.)))
        );
        assert_eq!(clip_segment((-50., -70.), (-60., -80.), -60., 6.), None);
    }

    #[test]
    fn curve_weight_scales_with_zoom() {
        assert_eq!(curve_width(1.), 1.5);
        assert_eq!(curve_width(2.), 3.);
    }

    #[test]
    fn spectrum_width_sits_under_the_general_curve() {
        assert_eq!(spectrum_width(1.), 1.25);
        assert_eq!(spectrum_width(2.), 2.5);
        // A zoomed-out card keeps a hairline instead of a dotted smear.
        assert_eq!(spectrum_width(0.5), 0.75);
        assert!(spectrum_width(1.) < curve_width(1.));
    }

    #[test]
    fn spectrum_trace_passes_through_every_measured_knot() {
        let points = [-30., -18., -24., -60.];
        let samples: Vec<_> = SpectrumTrace::new(&points, 0., 1., -96., 4).collect();
        // Four knots, four samples per span, plus the closing endpoint.
        assert_eq!(samples.len(), 3 * 4 + 1);
        for (index, knot) in points.iter().enumerate() {
            let sampled = samples[index * 4].1;
            assert!((sampled - f64::from(*knot)).abs() < 1e-9);
        }
        assert_eq!(samples[0].0, 0.);
        let last = samples.last().expect("a trace has samples");
        assert!((last.0 - 3.).abs() < 1e-9);
        assert!((last.1 - -60.).abs() < 1e-9);
    }

    #[test]
    fn spectrum_trace_never_overshoots_a_spike() {
        let points = [-60., -60., -6., -60., -60.];
        let samples: Vec<_> = SpectrumTrace::new(&points, 0., 1., -96., 6).collect();
        let peak = samples
            .iter()
            .map(|(_, db)| *db)
            .fold(f64::NEG_INFINITY, f64::max);
        let trough = samples
            .iter()
            .map(|(_, db)| *db)
            .fold(f64::INFINITY, f64::min);
        assert!(
            (peak - -6.).abs() < 1e-9,
            "the spike keeps its measured height"
        );
        assert!(
            (trough - -60.).abs() < 1e-9,
            "no false dip below the measured floor"
        );
        // Monotone between neighbours, so no sample leaves the data's range
        // and no false peak can appear between two bands.
        assert!(
            samples
                .iter()
                .all(|(_, db)| (-60. - 1e-9..=-6. + 1e-9).contains(db))
        );
    }

    #[test]
    fn spectrum_trace_holds_a_flat_run() {
        let points = [-42.; 5];
        let samples: Vec<_> = SpectrumTrace::new(&points, 0., 1., -96., 3).collect();
        assert!(
            samples.iter().all(|(_, db)| (db + 42.).abs() < 1e-12),
            "a plateau stays a plateau"
        );
    }

    #[test]
    fn spectrum_trace_parks_missing_bands_on_the_floor() {
        let points = [-96., -96., -40., -96., -96.];
        let samples: Vec<_> = SpectrumTrace::new(&points, 0., 1., -96., 4).collect();
        // The silent stretches sit exactly on the floor; only the measured
        // bump leaves it.
        assert!(samples[..5].iter().all(|(_, db)| (db + 96.).abs() < 1e-9));
        assert!(samples.iter().any(|(_, db)| (*db - -40.).abs() < 1e-9));
        // A non-finite band is missing data too, never a path coordinate.
        let points = [f32::NAN, -40., -42.];
        let samples: Vec<_> = SpectrumTrace::new(&points, 0., 1., -96., 2).collect();
        assert!((samples[0].1 + 96.).abs() < 1e-9);
        assert!(samples.iter().all(|(_, db)| db.is_finite()));
    }

    #[test]
    fn a_silent_run_stays_exactly_on_the_floor_at_every_density() {
        for steps in 1..=8 {
            assert!(SpectrumTrace::new(&[-96.; 4], 0., 1., -96., steps).all(|(_, db)| db == -96.));
        }
    }

    #[test]
    fn spectrum_level_clamps_and_treats_non_finite_as_missing() {
        assert_eq!(spectrum_level(f32::NAN, -96.), -96.);
        assert_eq!(spectrum_level(3., -96.), 0.);
        assert_eq!(spectrum_level(-120., -96.), -96.);
        assert_eq!(spectrum_level(-24., -96.), -24.);
    }

    #[test]
    fn spectrum_sampling_follows_the_width_and_stays_bounded() {
        let plot = plot();
        // 200 px over 120 knots: ~1.7 px per knot, two samples per knot.
        assert_eq!(spectrum_samples_per_knot(plot.width(), 120), 2);
        assert_eq!(spectrum_samples_per_knot(plot.width(), 480), 2);
        let wide = Plot::new(Bounds::new(
            point(px(0.), px(0.)),
            size(px(4_000.), px(100.)),
        ))
        .expect("a non-empty rect is a plot");
        assert_eq!(spectrum_samples_per_knot(wide.width(), 120), 8);
        assert_eq!(spectrum_samples_per_knot(wide.width(), 480), 7);
        // The per-knot cap alone would overrun the total; the total cap wins.
        let per_knot = spectrum_samples_per_knot(wide.width(), 1_000);
        assert_eq!(per_knot, 4);
        assert!(1_000 * per_knot < SPECTRUM_MAX_SAMPLES);
        // A thumbnail still samples every knot once.
        assert_eq!(spectrum_samples_per_knot(60., 480), 1);
    }

    #[test]
    fn spectrum_trace_handles_the_shipped_grid_sizes() {
        for count in [121usize, 481] {
            let points: Vec<f32> = (0..count)
                .map(|index| if index % 17 == 0 { -6. } else { -72. })
                .collect();
            let samples: Vec<_> = SpectrumTrace::new(&points, 0., 1., -96., 1).collect();
            // One sample per knot plus the closing endpoint: every measured
            // band is on the curve at both shipped resolutions.
            assert_eq!(samples.len(), count);
            assert!(samples.iter().all(|(_, db)| db.is_finite()));
        }
    }
}
