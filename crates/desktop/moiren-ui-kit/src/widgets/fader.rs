//! One numerical scale for the main Mixer's fader, ruler and meters.
use crate::observe::TestObserve;
use crate::theme;
use crate::widgets::scroll_step::{ScrollGesture, scroll_gesture};
use gpui_kit::prelude::*;
use gpui_kit::*;
use moiren_i18n::t;
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

pub struct FaderScale;

// --- Ruler and fader geometry ----------------------------------------------
// Every painted extent of the ruler, track, detent and cap, named once so
// the mixer strip and the tray flyout lay out from the same numbers. None of
// these moves the scale: `FaderScale::ANCHORS`, `position` and `gain` own
// the value ↔ position mapping, and the cap centers on whatever they return.

/// The ruler's type: `Mono/Metric Small` at the 10 px floor (FRONTEND §5.4),
/// the size and line box the strip meters' channel labels share through
/// [`LabelShapes`].
const RULER_TEXT: theme::TextStyle = theme::text::style(theme::TextRole::MetricXs);
/// The ruler's painted width: the tick labels right-align inside it.
const RULER_W: f32 = 26.;
/// A tick label's line box centers on its tick, so its top sits half the
/// line height above it; the `−∞` label hangs the same distance under the
/// track's bottom edge so it clears the finite ticks.
const RULER_LABEL_OFFSET_Y: f32 = 6.;
/// The labels' right inset, keeping them clear of the fader cap's overhang.
const RULER_RIGHT_INSET: f32 = 4.;

/// The fader element's own width; the ruler and the meters sit outside it.
const FADER_W: f32 = 32.;
/// The track's left edge and width inside [`FADER_W`]: x 13..19.
const TRACK_X: f32 = 13.;
const TRACK_W: f32 = 6.;
/// The 0 dB detent tick: a hairline crossing the track, 2 px past it per side.
const DETENT_X: f32 = 11.;
const DETENT_W: f32 = 10.;
const DETENT_H: f32 = 1.;
/// The fader cap: taller than wide, centered on the track (x 9..23 around
/// the track's 13..19, overhanging 4 px per side) and on the value (its top
/// at half the cap height above).
const THUMB_X: f32 = 9.;
const THUMB_W: f32 = 14.;
const THUMB_H: f32 = 22.;
const THUMB_RADIUS: f32 = 3.;
/// The grip slot punched through the cap: inset from both sides, 10 px down.
const SLOT_INSET_X: f32 = 2.;
const SLOT_Y: f32 = 10.;
const SLOT_H: f32 = 2.;

impl FaderScale {
    pub const ANCHORS: [(f64, f32); 10] = [
        (12., 0.),
        (6., 0.10),
        (0., 0.24),
        (-6., 0.38),
        (-12., 0.51),
        (-24., 0.67),
        (-36., 0.78),
        (-48., 0.86),
        (-60., 0.92),
        (-72., 0.97),
    ];

    /// Downwards from the track top. Silence has its own endpoint; finite
    /// gains below the last tick keep their value when snapshots synchronize.
    pub fn position(gain: f64) -> f32 {
        if gain <= 0. {
            return 1.;
        }
        let db = 20. * gain.log10();
        for pair in Self::ANCHORS.windows(2) {
            let [(high, top), (low, bottom)] = pair else {
                unreachable!()
            };
            if db >= *low {
                return top + ((high - db) / (high - low)).clamp(0., 1.) as f32 * (bottom - top);
            }
        }
        // Below the last tick the scale is the amplitude-linear tail of
        // [`Self::gain`] (gain = floor * (1 - position) / 0.03), and this
        // must be its exact inverse: a flat clamp here would collapse every
        // sub-floor gain onto the -72 dB tick, and each confirmed publish
        // would then yank a thumb the user had dragged below it back up —
        // fighting the drag until the pointer overshoots the rail and the
        // rail clamp lands the fader on digital silence.
        let floor = 10f64.powf(-72. / 20.);
        1. - (gain / floor * 0.03).min(1.) as f32
    }

    pub fn gain(position: f32) -> f64 {
        let position = position.clamp(0., 1.);
        if position >= 1. {
            return 0.;
        }
        for pair in Self::ANCHORS.windows(2) {
            let [(high, top), (low, bottom)] = pair else {
                unreachable!()
            };
            if position <= *bottom {
                let db = high + f64::from((position - top) / (bottom - top)) * (low - high);
                return 10f64.powf(db / 20.);
            }
        }
        // A short amplitude-linear segment reaches exact digital zero.
        10f64.powf(-72. / 20.) * f64::from((1. - position) / 0.03)
    }
}

/// Finite ticks that fit inside `track_height` without any two labels (or the
/// lowest kept label and the pinned `−∞` endpoint at `track_height`) overlapping
/// vertically. `FaderScale::ANCHORS` itself is unchanged so the gain ↔ position
/// curve stays identical at every height.
fn ruler_ticks_for_height(track_height: f32) -> impl Iterator<Item = (f64, f32)> {
    let min_gap = RULER_TEXT.line_height;
    let mut last_y: Option<f32> = None;
    FaderScale::ANCHORS.into_iter().filter(move |&(db, y)| {
        // Keep the finite anchor on the curve, but never paint `-72` next to `−∞`.
        if db == -72. {
            return false;
        }
        let py = track_height * y;
        let clears_prev = last_y.is_none_or(|prev| py - prev >= min_gap);
        let clears_inf = track_height - py >= min_gap;
        if clears_prev && clears_inf {
            last_y = Some(py);
            true
        } else {
            false
        }
    })
}

/// These children all fill the same inset track. Relative positions therefore
/// share geometry even when the window or display scale changes.
pub fn ruler() -> Div {
    // A ruler is one painted surface, rather than eleven independently laid
    // out labels on every animation frame. It shares the track's exact bounds.
    div().w(px(RULER_W)).h_full().flex_none().child(
        canvas(
            |_, _, _| {},
            |bounds, _, window, cx| {
                let track_height: f32 = bounds.size.height.into();
                for (db, y) in ruler_ticks_for_height(track_height) {
                    paint_text(
                        &format!("{db:+.0}"),
                        point(
                            bounds.left(),
                            bounds.top() + bounds.size.height * y - px(RULER_LABEL_OFFSET_Y),
                        ),
                        RULER_TEXT.size,
                        TextAlign::Right,
                        Some(bounds.size.width - px(RULER_RIGHT_INSET)),
                        window,
                        cx,
                    );
                }
                paint_text(
                    "−∞",
                    point(bounds.left(), bounds.bottom() - px(RULER_LABEL_OFFSET_Y)),
                    RULER_TEXT.size,
                    TextAlign::Right,
                    Some(bounds.size.width - px(RULER_RIGHT_INSET)),
                    window,
                    cx,
                );
            },
        )
        .size_full(),
    )
}

fn paint_text(
    text: &str,
    origin: Point<Pixels>,
    font_size: f32,
    align: TextAlign,
    width: Option<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let line = window.text_system().shape_line(
        text.to_owned().into(),
        px(font_size),
        &[TextRun {
            len: text.len(),
            font: font(theme::FONT_MONO),
            color: theme::fg::MUTED,
            ..Default::default()
        }],
        None,
    );
    let _ = line.paint(origin, px(RULER_TEXT.line_height), align, width, window, cx);
}

/// The hot layer's static label shaping cache, shared across strips and
/// keyed by (text, font size): the strip meters' "L"/"R"/channel-number
/// labels repaint every display frame, but their texts come from a tiny
/// fixed population, so keying turns per-frame shaping into lookups forever
/// — the same text-keyed move the strip readouts made with the mixer page's
/// `ReadoutShapes` cache (audit A-2, the HC-8 residual). The key carries the
/// font size because label call sites shape at their own sizes; the font
/// family, weight and color are compile-time constants of the shared
/// painter above, and any future parameterization must join the key.
#[derive(Default)]
pub struct LabelShapes {
    /// Shaped lines grouped by font size (raw `f32` bits): the inner maps
    /// look up by `&str`, so a hit never allocates.
    lines: HashMap<u32, HashMap<String, gpui_kit::ShapedLine>>,
    /// Test census: real shaper runs and the texts painted through the
    /// cache.
    #[cfg(feature = "gpui-test")]
    census: LabelCensus,
}

#[cfg(feature = "gpui-test")]
#[derive(Default)]
struct LabelCensus {
    shapes: usize,
    painted: std::collections::BTreeSet<String>,
}

/// Far above the honest label population (the fixed L/R pair, one number per
/// channel, one "{channels} ch" per channel count); a pathological feed that
/// exceeds it clears the cache and pays reshapes again instead of growing
/// without bound.
const LABEL_SHAPE_CACHE_CAP: usize = 512;

impl LabelShapes {
    /// Paint `text` through the cache: shape only on a (text, size) miss,
    /// then paint exactly like the free [`paint_text`]. The signature mirrors
    /// that free painter one receiver wider.
    #[allow(clippy::too_many_arguments)]
    pub fn paint_text(
        &mut self,
        text: &str,
        origin: Point<Pixels>,
        font_size: f32,
        align: TextAlign,
        width: Option<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        #[cfg(feature = "gpui-test")]
        self.census.painted.insert(text.to_owned());
        let Some(line) = self.line(text, font_size, window) else {
            return;
        };
        let _ = line.paint(origin, px(RULER_TEXT.line_height), align, width, window, cx);
    }

    /// The shaped line for `(text, font_size)`, running the shaper only on a
    /// cache miss.
    fn line(
        &mut self,
        text: &str,
        font_size: f32,
        window: &mut Window,
    ) -> Option<&gpui_kit::ShapedLine> {
        let size = font_size.to_bits();
        if !self
            .lines
            .get(&size)
            .is_some_and(|lines| lines.contains_key(text))
        {
            let entries: usize = self.lines.values().map(HashMap::len).sum();
            if entries >= LABEL_SHAPE_CACHE_CAP {
                self.lines.clear();
            }
            let line = window.text_system().shape_line(
                text.to_owned().into(),
                px(font_size),
                &[TextRun {
                    len: text.len(),
                    font: font(theme::FONT_MONO),
                    color: theme::fg::MUTED,
                    ..Default::default()
                }],
                None,
            );
            self.lines
                .entry(size)
                .or_default()
                .insert(text.to_owned(), line);
            #[cfg(feature = "gpui-test")]
            {
                self.census.shapes += 1;
            }
        }
        self.lines.get(&size).and_then(|lines| lines.get(text))
    }
}

#[cfg(feature = "gpui-test")]
impl LabelShapes {
    /// How many shaper runs the cache has needed, and how many distinct
    /// (text, size) entries it holds. Every run inserts exactly one entry,
    /// so the pair pins "one shape per distinct label, everything else is a
    /// lookup".
    pub fn stats(&self) -> (usize, usize) {
        let entries: usize = self.lines.values().map(HashMap::len).sum();
        (self.census.shapes, entries)
    }

    /// The distinct texts painted through the cache so far.
    pub fn painted(&self) -> std::collections::BTreeSet<String> {
        self.census.painted.clone()
    }
}

/// Shared wheel/double-click commit for one computed value: writes the
/// slider value and dispatches the graph edit.
pub type Commit = Rc<dyn Fn(f32, &mut Window, &mut App)>;

/// Interaction beyond dragging, supplied by the value-space owner: wheel
/// stepping and the double-click reset. `commit` writes the slider value and
/// dispatches the graph edit as one step; `set_value` emits no
/// [`base::slider::SliderEvent::Change`], so committing never feeds back into
/// the drag path.
#[derive(Clone)]
pub struct SliderBehavior {
    /// Wheel travel: (current value, signed notches) -> new value. +1 is one
    /// notch up/right (increase), -1 down/left; fine-grained wheels pass a
    /// fraction of a notch.
    pub step: Rc<dyn Fn(f32, f32) -> f32>,
    /// Value a double click restores (unity / default / center).
    pub reset: f32,
    /// Commit an externally computed value: set slider value + dispatch the
    /// graph edit.
    pub commit: Commit,
}

impl SliderBehavior {
    /// Apply the same relative gesture to element and canvas sliders. Use the
    /// local thumb, not a published value that may still be a frame behind.
    pub fn scroll(
        &self,
        state: &Entity<base::slider::SliderState>,
        gesture: ScrollGesture,
        window: &mut Window,
        cx: &mut App,
    ) {
        let slider = state.read(cx);
        let current = slider.value().end();
        let (min, max) = (slider.min_value(), slider.max_value());
        let value = match gesture {
            ScrollGesture::Notch(notches) => (self.step)(current, notches),
            ScrollGesture::Pan(travel) => (current + travel * (max - min)).clamp(min, max),
        };
        if value != current {
            (self.commit)(value, window, cx);
        }
    }
}

/// Wraps a slider in the shared gesture surface: a wheel notch steps by
/// `behavior.step`, a touchpad pan tracks the fingers proportionally, and a
/// double click restores `behavior.reset` — all through `commit`.
///
/// Only scroll travel on the control's own `axis` is a value gesture, and
/// Shift+wheel never is (see [`scroll_gesture`]): everything else stays
/// unconsumed and propagates, so a horizontal scroll container under the
/// control keeps working. Propagation stops the moment the gesture is
/// classified as ours, before the value changes, so adjusting a slider still
/// never scrolls the surrounding strip or panel container.
fn gestures(
    state: &Entity<base::slider::SliderState>,
    behavior: &SliderBehavior,
    axis: Axis,
    slider: impl IntoElement,
) -> Stateful<Div> {
    let hint = t!("Scroll to adjust · double-click to reset").to_string();
    // The gesture surface's own bounds: a pan maps its travel onto this
    // extent so the thumb tracks the fingers one-to-one.
    let surface = Rc::new(Cell::new(Bounds::default()));
    div()
        .id(("slider-gestures", state.entity_id()))
        .relative()
        .tooltip(move |window, cx| component::tooltip::Tooltip::new(hint.clone()).build(window, cx))
        .on_scroll_wheel({
            let state = state.clone();
            let behavior = behavior.clone();
            let surface = surface.clone();
            move |event: &ScrollWheelEvent, window, cx| {
                let length = axis_length(axis, surface.get());
                let Some(gesture) = scroll_gesture(&event.delta, axis, length, &event.modifiers)
                else {
                    return;
                };
                // Classified as this control's own gesture: claim it now, so
                // the container never scrolls under a wheel step.
                cx.stop_propagation();
                behavior.scroll(&state, gesture, window, cx);
            }
        })
        // The double click resets on its second press, in the capture phase,
        // ahead of everything under the pointer. The first press jumps the
        // thumb to the pointer, so the second lands on the thumb — which
        // claims its presses for itself, so a bubble-phase click handler
        // here never counted to two. Stopping the press also keeps the track
        // from re-jumping and gpui from starting a drag on it.
        //
        // The reset is a drag, not a click: gpui initializes a drag's click
        // count to 0, and a press inside a drag's grab region keeps it there.
        // It never needs the platform's double-click count — see
        // [`resets_on_press`] for the one press that does.
        .capture_any_mouse_down({
            let behavior = behavior.clone();
            move |event: &MouseDownEvent, window, cx| {
                if event.button == MouseButton::Left && resets_on_press(event.click_count) {
                    cx.stop_propagation();
                    (behavior.commit)(behavior.reset, window, cx);
                }
            }
        })
        .child(
            canvas(move |bounds, _, _| surface.set(bounds), |_, _, _, _| {})
                .absolute()
                .size_full(),
        )
        .child(slider)
}

/// The press's click count that a double-click reset acts on. A press
/// outside any drag reports the platform's window-wide double-click count,
/// which keeps climbing with *any* two quick clicks anywhere in the window —
/// including clicks on other controls, such as a meter-surface clip reset.
/// Acting on it made those later, unrelated presses read as a double click:
/// this capture-phase handler consumed them before the control under the
/// pointer saw them (the clip lamp that would not go out). The clicks that
/// matter here — the pair a user aims at the fader — are already recounted
/// per grab region by gpui itself (the track and the thumb each start their
/// own drag), and they arrive as 0; the press that lands outside every grasp
/// region is the one the count is for, so only its second click resets.
fn resets_on_press(click_count: usize) -> bool {
    click_count != 1
}

/// Extent of `bounds` along `axis`, the length pans travel across.
fn axis_length(axis: Axis, bounds: Bounds<Pixels>) -> f32 {
    match axis {
        Axis::Vertical => f32::from(bounds.size.height),
        Axis::Horizontal => f32::from(bounds.size.width),
    }
}

/// Linear position of `value` inside the slider's own value range, 0..1.
/// Pure so the geometry tests run without a rendered slider.
fn normalized_value(value: f32, min: f32, max: f32) -> f32 {
    let span = max - min;
    if span <= 0. {
        return 0.;
    }
    ((value - min) / span).clamp(0., 1.)
}

/// Vertical thumb position from the track top. The fader's slider value space
/// is inverted (1 = top), so the thumb rides at `1 - normalized`.
fn thumb_top(value: f32, min: f32, max: f32) -> f32 {
    1. - normalized_value(value, min, max)
}

/// Vertical channel fader for the main mixer and the tray flyout: a flat
/// capsule track, a fill from the thumb down to the quiet end, a 0 dB detent
/// tick, and a classic fader cap — taller than wide, light-bodied with a dark horizontal slot —
/// centered on the current value. The widget reads its value from the slider
/// state, so callers never duplicate the gain mapping.
pub fn fader(
    state: &Entity<base::slider::SliderState>,
    behavior: &SliderBehavior,
    cx: &App,
) -> Stateful<Div> {
    let slider = state.read(cx);
    let thumb = thumb_top(slider.value().end(), slider.min_value(), slider.max_value());
    gestures(
        state,
        behavior,
        Axis::Vertical,
        base::slider::Slider::new(state)
            .vertical()
            .relative()
            .size_full()
            // Keep the indicator: gpui uses it to record pointer mapping bounds.
            // Without it the state keeps zero bounds and drags map to NaN.
            .child(
                base::slider::SliderIndicator::new(state)
                    .absolute()
                    .left(px(TRACK_X))
                    .top_0()
                    .w(px(TRACK_W))
                    .h_full(),
            )
            .child(
                base::slider::SliderTrack::new(state)
                    .axis(Axis::Vertical)
                    .absolute()
                    .left(px(TRACK_X))
                    .top_0()
                    .w(px(TRACK_W))
                    .h_full()
                    .rounded(px(theme::RADIUS_SM))
                    .bg(theme::surface::CANVAS)
                    .border_1()
                    .border_color(theme::border::DEFAULT),
            )
            .child(
                // The value space is inverted: everything louder than the thumb
                // lights up between it and the bottom (quiet) end.
                div()
                    .absolute()
                    .left(px(TRACK_X))
                    .top(relative(thumb))
                    .bottom_0()
                    .w(px(TRACK_W))
                    .rounded(px(theme::RADIUS_SM))
                    .bg(theme::surface::TRACK),
            )
            .child(
                div()
                    .absolute()
                    .left(px(DETENT_X))
                    .top(relative(FaderScale::position(1.)))
                    .w(px(DETENT_W))
                    .h(px(DETENT_H))
                    .bg(theme::fg::MUTED),
            )
            .child(
                base::slider::SliderThumb::new(state)
                    .axis(Axis::Vertical)
                    .absolute()
                    // The cap's geometry is [`THUMB_X`] / [`THUMB_W`] /
                    // [`THUMB_H`]: centered on the track and on the value.
                    .left(px(THUMB_X))
                    .top(relative(thumb))
                    // Half the cap height keeps it centered on the value.
                    .mt(px(-(THUMB_H / 2.)))
                    .w(px(THUMB_W))
                    .h(px(THUMB_H))
                    .rounded(px(THUMB_RADIUS))
                    // A light body so the cap reads against the dark page; the
                    // grip is a dark slot punched through it.
                    .bg(theme::fg::PRIMARY)
                    .border_1()
                    .border_color(theme::border::STRONG)
                    .child(
                        div()
                            .absolute()
                            .left(px(SLOT_INSET_X))
                            .right(px(SLOT_INSET_X))
                            .top(px(SLOT_Y))
                            .h(px(SLOT_H))
                            .bg(theme::surface::RAISED),
                    ),
            ),
    )
    .flex_none()
    .w(px(FADER_W))
    .h_full()
}

/// The send bars' value space: the channel fader's [`FaderScale`] laid along
/// the horizontal axis. A slider value IS its fill fraction — the pointer maps
/// onto this space directly, so the painted fill tracks the mouse and the
/// touchpad one-to-one with no second mapping to drift out of sync. 0 is
/// exact silence at the quiet (left) rail, unity sits at the scale's 0 dB
/// anchor three quarters along, and 1 is the +12 dB scale top filling the bar
/// flush against the loud (right) rail (boosts past it pin at full).
pub fn send_value(gain: f64) -> f32 {
    1. - FaderScale::position(gain)
}

/// [`send_value`]'s inverse: the gain a send slider value stands for. The
/// write-back (`sync_sliders`) and the drag dispatch both go through this one
/// pair, so a value painted at a fraction also commits the gain whose fill is
/// that fraction.
pub fn send_gain(value: f32) -> f64 {
    FaderScale::gain(1. - value)
}

/// Visible height of the send level bar. Off the spacing grid on purpose:
/// twice the accent bar width, the same thickness the approved prototype
/// shipped (`ACCENT_BAR_W × 2`).
pub const SEND_BAR_H: f32 = 4.;

/// The send level bar: a plain rectangular controller — no thumb, no rounded
/// corners, flush at both ends. The whole bar is the control: the fill's
/// extent is the level, growing from the quiet (left) end toward the loud
/// (right) end — silence empties it, unity reaches three quarters, and the
/// +12 dB scale top fills it flush against the right edge. The track is
/// [`theme::surface::RAISED`] for every
/// send regardless of selection or mute; muting only grays the fill. The 4 px
/// under the track are breathing room and part of the drag hit area, so the
/// element is twice [`SEND_BAR_H`] tall while the visible strip stays 4 px.
pub fn send_bar(
    state: &Entity<base::slider::SliderState>,
    behavior: &SliderBehavior,
    muted: bool,
    cx: &App,
) -> Stateful<Div> {
    let slider = state.read(cx);
    // The value space IS the fill fraction (see [`send_value`]): paint the
    // position the slider reports, never a second dB detour.
    let fill = normalized_value(slider.value().end(), slider.min_value(), slider.max_value());
    gestures(
        state,
        behavior,
        Axis::Horizontal,
        base::slider::Slider::new(state)
            .horizontal()
            .relative()
            .size_full()
            // The pointer mapping and the drag hitbox span the whole element,
            // the 4 px below the visible strip included.
            .child(
                base::slider::SliderIndicator::new(state)
                    .absolute()
                    .left_0()
                    .top_0()
                    .w_full()
                    .h_full(),
            )
            .child(
                base::slider::SliderTrack::new(state)
                    .axis(Axis::Horizontal)
                    .absolute()
                    .left_0()
                    .top_0()
                    .w_full()
                    .h_full(),
            )
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .w_full()
                    .h(px(SEND_BAR_H))
                    .bg(theme::surface::RAISED),
            )
            .child(
                div()
                    .id(SharedString::from(format!(
                        "send-fill-{}",
                        state.entity_id()
                    )))
                    .absolute()
                    .left_0()
                    .top_0()
                    .w(relative(fill))
                    .h(px(SEND_BAR_H))
                    .bg(if muted {
                        theme::surface::TRACK
                    } else {
                        theme::signal::INPUT
                    })
                    .gpui_test_observe(),
            ),
    )
    .flex_none()
    .w_full()
    // Track + the hit-area strip below it.
    .h(px(SEND_BAR_H * 2.))
}

/// Quantizes a normalized `0.0..=1.0` value to `step` and clamps to unit range.
fn quantize_unit(value: f32, step: f32) -> f32 {
    let clamped = value.clamp(0., 1.);
    if step <= 0. {
        return clamped;
    }
    ((clamped / step).round() * step).clamp(0., 1.)
}

#[derive(Clone)]
struct LinearSliderDrag(ElementId);

impl Render for LinearSliderDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

/// Horizontal linear slider (`0.0..=1.0`) styled with the same recessed
/// workstation groove, neutral track fill, and slotted fader cap as [`fader`].
/// `value: None` represents an unknown or mixed reading and renders the empty
/// groove with no thumb so it never masquerades as `0%`; wheel travel never
/// invents a baseline for an unknown reading.
pub fn linear_slider(
    id: impl Into<ElementId>,
    value: Option<f32>,
    enabled: bool,
    step: f32,
    reset: Option<f32>,
    on_change: impl Fn(f32, &mut App) + 'static,
) -> impl IntoElement {
    let id: ElementId = id.into();
    let bounds = Rc::new(Cell::new(Bounds::<Pixels>::default()));
    let on_change = Rc::new(on_change);
    let set_at = {
        let on_change = on_change.clone();
        Rc::new(move |x: Pixels, rect: Bounds<Pixels>, cx: &mut App| {
            if rect.size.width > px(0.) {
                let raw = f32::from(x - rect.left()) / f32::from(rect.size.width);
                on_change(quantize_unit(raw, step), cx);
            }
        })
    };
    let clamped = value.map(|v| v.clamp(0., 1.));
    let track_border = if enabled {
        theme::border::DEFAULT
    } else {
        theme::border::HAIRLINE
    };
    let fill_color = if enabled {
        theme::surface::TRACK
    } else {
        theme::surface::RAISED
    };
    let cap_bg = if enabled {
        theme::fg::PRIMARY
    } else {
        theme::fg::MUTED
    };
    let cap_border = if enabled {
        theme::border::STRONG
    } else {
        theme::border::DEFAULT
    };
    let hint = reset.map(|_| t!("Scroll to adjust · double-click to reset").to_string());
    div()
        .id(id.clone())
        .relative()
        .h(px(20.))
        .w_full()
        .flex()
        .items_center()
        .child(
            div()
                .relative()
                .h(px(TRACK_W))
                .w_full()
                .rounded(px(theme::RADIUS_SM))
                .bg(theme::surface::CANVAS)
                .border_1()
                .border_color(track_border)
                .when_some(clamped, |track, v| {
                    track.child(
                        div()
                            .h_full()
                            .w(relative(v))
                            .rounded(px(theme::RADIUS_SM))
                            .bg(fill_color),
                    )
                }),
        )
        .when_some(clamped, |slider, v| {
            slider.child(
                div()
                    .absolute()
                    .left(relative(v))
                    .ml(px(-5.))
                    .w(px(10.))
                    .h(px(14.))
                    .rounded(px(THUMB_RADIUS))
                    .bg(cap_bg)
                    .border_1()
                    .border_color(cap_border)
                    .child(
                        div()
                            .absolute()
                            .top(px(2.))
                            .bottom(px(2.))
                            .left(px(4.))
                            .w(px(2.))
                            .bg(theme::surface::RAISED),
                    ),
            )
        })
        .child(
            canvas(
                {
                    let bounds = bounds.clone();
                    move |rect, _, _| bounds.set(rect)
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0(),
        )
        .when(enabled, |slider| {
            let drag_id = id.clone();
            let move_id = id;
            let wheel_bounds = bounds.clone();
            let wheel_change = on_change.clone();
            let reset_change = on_change;
            slider
                .cursor(CursorStyle::PointingHand)
                .when_some(hint, |s, text| {
                    s.tooltip(move |window, cx| {
                        component::tooltip::Tooltip::new(text.clone()).build(window, cx)
                    })
                })
                .on_mouse_down(MouseButton::Left, {
                    let set_at = set_at.clone();
                    let bounds = bounds;
                    move |event, _, cx| {
                        if let Some(target) = reset
                            && event.click_count >= 2
                        {
                            reset_change(quantize_unit(target, step), cx);
                        } else {
                            set_at(event.position.x, bounds.get(), cx);
                        }
                        cx.stop_propagation();
                    }
                })
                .on_drag(LinearSliderDrag(drag_id), |drag, _, _, cx| {
                    cx.new(|_| drag.clone())
                })
                .on_drag_move(move |event: &DragMoveEvent<LinearSliderDrag>, _, cx| {
                    if event.drag(cx).0 == move_id {
                        set_at(event.event.position.x, event.bounds, cx);
                        cx.stop_propagation();
                    }
                })
                .on_scroll_wheel(move |event: &ScrollWheelEvent, _, cx| {
                    let width = f32::from(wheel_bounds.get().size.width);
                    let Some(gesture) =
                        scroll_gesture(&event.delta, Axis::Horizontal, width, &event.modifiers)
                    else {
                        return;
                    };
                    cx.stop_propagation();
                    let Some(current) = value else {
                        return;
                    };
                    let next = match gesture {
                        ScrollGesture::Notch(notches) => {
                            quantize_unit(current + notches * step, step)
                        }
                        ScrollGesture::Pan(travel) => quantize_unit(current + travel, step),
                    };
                    if (next - current).abs() > f32::EPSILON {
                        wheel_change(next, cx);
                    }
                })
        })
        .gpui_test_observe()
}

#[cfg(test)]
mod tests {
    use super::FaderScale;

    #[test]
    fn quantize_unit_clamps_and_snaps_to_step() {
        use super::quantize_unit;
        assert_eq!(quantize_unit(-0.2, 0.01), 0.);
        assert_eq!(quantize_unit(1.4, 0.01), 1.);
        assert!((quantize_unit(0.336, 0.01) - 0.34).abs() < 1e-6);
        assert!((quantize_unit(0.334, 0.01) - 0.33).abs() < 1e-6);
        assert!((quantize_unit(0.334, 0.) - 0.334).abs() < 1e-6);
    }

    #[test]
    fn scale_aligns_working_levels_and_round_trips() {
        for (db, y) in [
            (12., 0.),
            (6., 0.10),
            (0., 0.24),
            (-6., 0.38),
            (-12., 0.51),
            (-24., 0.67),
            (-36., 0.78),
            (-48., 0.86),
            (-60., 0.92),
            (-72., 0.97),
        ] {
            let gain = 10f64.powf(db / 20.);
            assert!((FaderScale::position(gain) - y).abs() < 0.00001);
            assert!((20. * FaderScale::gain(y).log10() - db).abs() < 0.0001);
        }
        for db in -71..13 {
            let gain = 10f64.powf(f64::from(db) / 20.);
            assert!(
                (20. * FaderScale::gain(FaderScale::position(gain)).log10() - f64::from(db)).abs()
                    < 0.001
            );
        }
    }

    #[test]
    fn silence_is_distinct_from_finite_values_below_the_last_tick() {
        assert_eq!(FaderScale::position(0.), 1.);
        assert_eq!(FaderScale::gain(1.), 0.);
        // The tail inverts gain()'s amplitude-linear segment exactly, so a
        // sub-floor gain maps onto its own position below the -72 dB tick.
        let floor = 10f64.powf(-72. / 20.);
        assert!(
            (f64::from(FaderScale::position(1e-5)) - (1. - (1e-5 / floor * 0.03))).abs() < 1e-6
        );
        assert!(FaderScale::gain(0.99) > 0.);
    }

    #[test]
    fn tail_positions_round_trip_through_the_amplitude_linear_segment() {
        // Every sub-floor gain must survive the write-back round trip: the
        // thumb a user dragged below -72 dB is where the next snapshot puts
        // it again, instead of collapsing onto the tick and fighting the
        // drag until the rail clamp lands on digital silence.
        for step in 1..24 {
            let position = 0.97 + 0.03 * (step as f32) / 24.;
            let gain = FaderScale::gain(position);
            assert!(gain > 0., "tail position {position} must stay finite");
            let round = FaderScale::position(gain);
            assert!(
                (round - position).abs() < 1e-6,
                "tail round trip moved {position} to {round}"
            );
        }
    }

    #[test]
    fn normalized_maps_values_inside_the_slider_range() {
        use super::{normalized_value, thumb_top};
        assert_eq!(normalized_value(0., 0., 1.), 0.);
        assert_eq!(normalized_value(0.5, 0., 1.), 0.5);
        assert_eq!(normalized_value(12., -60., 24.), 72. / 84.);
        assert_eq!(normalized_value(-70., -60., 24.), 0.);
        assert_eq!(normalized_value(30., -60., 24.), 1.);
        // A degenerate span keeps the thumb at the quiet end instead of NaN.
        assert_eq!(normalized_value(5., 5., 5.), 0.);
        assert_eq!(thumb_top(0., 0., 1.), 1.);
    }

    #[test]
    fn send_values_lay_the_fader_scale_on_the_bar_axis() {
        use super::send_value;
        // The bar's value space is the fader's scale mirrored onto the width:
        // silence empties the bar at the left rail, unity reaches its 0 dB
        // anchor three quarters along, and the +12 dB scale top fills it.
        assert_eq!(send_value(0.), 0.);
        assert!((send_value(1.) - 0.76).abs() < 0.0001);
        assert_eq!(send_value(10f64.powf(12. / 20.)), 1.);
        // Boosts past the scale top pin at full, exactly like the fader's top
        // anchor.
        assert_eq!(send_value(10f64.powf(24. / 20.)), 1.);
    }

    #[test]
    fn the_send_value_space_round_trips_through_the_scale() {
        use super::{send_gain, send_value};
        // The dispatch (value -> gain) and the write-back (gain -> value)
        // share one inverse pair, so a value painted at a fraction commits
        // the gain whose fill is that fraction — the bar can never disagree
        // with the committed level.
        for step in 0..=100 {
            let value = step as f32 / 100.;
            assert!((send_value(send_gain(value)) - value).abs() < 0.0001);
        }
        for db in -72..=12 {
            let gain = 10f64.powf(f64::from(db) / 20.);
            assert!((20. * send_gain(send_value(gain)).log10() - f64::from(db)).abs() < 0.001);
        }
    }

    #[test]
    fn vertical_thumb_positions_mirror_the_fader_scale() {
        use super::thumb_top;
        // The slider's inverted value space round-trips through the scale: a
        // value derived from a gain puts the thumb at the gain's position.
        for (db, position) in FaderScale::ANCHORS {
            let gain = 10f64.powf(db / 20.);
            let value = 1. - FaderScale::position(gain);
            assert!((thumb_top(value, 0., 1.) - position).abs() < 0.00001);
        }
    }

    #[test]
    fn ruler_ticks_never_collide_across_track_heights() {
        use super::{RULER_TEXT, ruler_ticks_for_height};
        for height in [0.0_f32, 80.0, 120.0, 140.0, 160.0, 205.0, 350.0] {
            let ticks: Vec<(f64, f32)> = ruler_ticks_for_height(height).collect();
            for pair in ticks.windows(2) {
                let (a, b) = (pair[0], pair[1]);
                assert!(
                    (b.1 - a.1) * height >= RULER_TEXT.line_height - 1e-4,
                    "ticks {a:?} and {b:?} overlap at height {height}"
                );
            }
            if let Some(&last) = ticks.last() {
                assert!(
                    height - last.1 * height >= RULER_TEXT.line_height - 1e-4,
                    "tick {last:?} overlaps -inf at height {height}"
                );
            }
        }
        let dbs = |h: f32| -> Vec<f64> { ruler_ticks_for_height(h).map(|(db, _)| db).collect() };
        assert_eq!(dbs(140.0), vec![12., 6., 0., -6., -12., -24., -36.]);
        assert_eq!(
            dbs(205.0),
            vec![12., 6., 0., -6., -12., -24., -36., -48., -60.]
        );
        assert_eq!(
            dbs(350.0),
            vec![12., 6., 0., -6., -12., -24., -36., -48., -60.]
        );
    }
}

/// Wheel binding at the element level: which events the gesture surface
/// claims, and whether the value moved. The classifier's own axis and Shift
/// rules are unit-tested in `scroll_step`; these drive the same events
/// through the rendered fader, so a handler that stops propagation before
/// deciding — or that reads the wrong delta component — fails here.
#[cfg(all(test, feature = "gpui-test"))]
mod gesture_tests {
    use super::{SliderBehavior, fader, linear_slider};
    use gpui_kit::base::slider::SliderState;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        AppContext, Entity, IntoElement, Modifiers, ParentElement, Pixels, Point, Render,
        ScrollDelta, ScrollWheelEvent, Styled, TouchPhase, VisualTestContext, Window, div, point,
        px,
    };
    use std::cell::Cell;
    use std::rc::Rc;

    /// A bare vertical fader over a track tall enough to lay out, committing
    /// into a cell instead of the graph.
    struct FaderView {
        state: Entity<SliderState>,
        behavior: SliderBehavior,
    }

    impl Render for FaderView {
        fn render(&mut self, _: &mut Window, cx: &mut gpui_kit::Context<Self>) -> impl IntoElement {
            // 320px of track: a pan's normalization stays far from the rails.
            div()
                .p(px(20.))
                .w(px(80.))
                .h(px(320.))
                .child(fader(&self.state, &self.behavior, cx))
        }
    }

    /// The fader at value 0.5, plus the cell its commits land in.
    fn fader_view(
        cx: &mut gpui_kit::TestAppContext,
    ) -> (&mut VisualTestContext, Rc<Cell<Option<f32>>>) {
        let committed: Rc<Cell<Option<f32>>> = Rc::new(Cell::new(None));
        let state = cx.new(|_| {
            SliderState::new()
                .min(0.)
                .max(1.)
                .step(0.0001)
                .default_value(0.5)
        });
        let sink = committed.clone();
        let behavior = SliderBehavior {
            // A tenth of the range per notch: the exact step belongs to
            // another slice, these tests only ask whether the value moved.
            step: Rc::new(|value, notches| (value + notches * 0.1).clamp(0., 1.)),
            reset: 0.5,
            commit: Rc::new(move |value, _window, _cx| sink.set(Some(value))),
        };
        let (_, cx) = cx.add_window_view(|_, _| FaderView { state, behavior });
        cx.update(|window, cx| window.render_frame(cx));
        (cx, committed)
    }

    /// Scroll the wheel over the fader's track; `Some` is the committed value
    /// (only a consumed gesture commits), `None` that the surface left the
    /// event alone.
    ///
    /// The gesture surface itself registers no observation entry (it is only
    /// an ancestor of the observed slider parts), so the pointer goes to the
    /// observed track's centre — inside the surface's own bounds — and the
    /// wheel event is dispatched at that same point.
    fn wheel(
        cx: &mut VisualTestContext,
        committed: &Rc<Cell<Option<f32>>>,
        delta: ScrollDelta,
        modifiers: Modifiers,
    ) -> Option<f32> {
        let position: Point<Pixels> =
            cx.update(|window, _| window.find("slider-bar-container").bounds().center());
        // The wheel hitbox only answers scroll events under a hovered region
        // (`should_handle_scroll`), so the pointer has to arrive first.
        cx.simulate_mouse_move(position, None, modifiers);
        committed.set(None);
        cx.simulate_event(ScrollWheelEvent {
            position,
            delta,
            modifiers,
            touch_phase: TouchPhase::Moved,
        });
        committed.get()
    }

    /// A horizontal scroll over a vertical fader — trackpad pixels or a tilt
    /// wheel's lines — is not this control's travel: the gain must stay put
    /// and the event stays free for whatever scrolls horizontally.
    #[gpui_kit::test]
    fn horizontal_travel_never_moves_a_vertical_fader(cx: &mut gpui_kit::TestAppContext) {
        let (cx, committed) = fader_view(cx);
        for delta in [
            ScrollDelta::Pixels(point(px(30.), px(0.))),
            ScrollDelta::Pixels(point(px(-30.), px(0.))),
            ScrollDelta::Lines(point(3., 0.)),
            ScrollDelta::Lines(point(-3., 0.)),
        ] {
            assert_eq!(
                wheel(cx, &committed, delta, Modifiers::default()),
                None,
                "{delta:?} lies across the fader and must not step it"
            );
        }
        // A diagonal pan is the fader's own event (it has vertical travel);
        // only that vertical component reaches the value.
        let moved = wheel(
            cx,
            &committed,
            ScrollDelta::Pixels(point(px(30.), px(-30.))),
            Modifiers::default(),
        );
        assert!(
            moved.is_some_and(|value| value > 0.5),
            "a diagonal pan's vertical travel still reaches the fader: {moved:?}"
        );
    }

    /// Shift+wheel is the system's horizontal-scroll gesture: it must pass
    /// through the fader untouched, in either delta unit.
    #[gpui_kit::test]
    fn shift_wheel_passes_through_a_vertical_fader(cx: &mut gpui_kit::TestAppContext) {
        let (cx, committed) = fader_view(cx);
        for delta in [
            // What Windows reports for Shift+wheel ...
            ScrollDelta::Lines(point(3., 0.)),
            // ... and every other spelling a device might use for it.
            ScrollDelta::Lines(point(0., 3.)),
            ScrollDelta::Lines(point(0., -3.)),
            ScrollDelta::Pixels(point(px(0.), px(-30.))),
            ScrollDelta::Pixels(point(px(30.), px(0.))),
        ] {
            assert_eq!(
                wheel(cx, &committed, delta, Modifiers::shift()),
                None,
                "{delta:?} under Shift must not adjust audio"
            );
        }
    }

    /// A plain vertical wheel is still the fader's own gesture: one notch per
    /// whole-line event, up meaning louder.
    #[gpui_kit::test]
    fn a_vertical_wheel_notch_still_steps_a_vertical_fader(cx: &mut gpui_kit::TestAppContext) {
        let (cx, committed) = fader_view(cx);
        let up = wheel(
            cx,
            &committed,
            ScrollDelta::Lines(point(0., 3.)),
            Modifiers::default(),
        );
        assert!(
            (up.unwrap_or_default() - 0.6).abs() < 1e-6,
            "wheel up is one notch toward max: {up:?}"
        );
        let down = wheel(
            cx,
            &committed,
            ScrollDelta::Lines(point(0., -3.)),
            Modifiers::default(),
        );
        assert!(
            (down.unwrap_or_default() - 0.4).abs() < 1e-6,
            "wheel down is one notch toward min: {down:?}"
        );
    }

    struct LinearSliderView {
        value: Option<f32>,
        changes: Rc<Cell<usize>>,
    }

    impl Render for LinearSliderView {
        fn render(
            &mut self,
            _: &mut Window,
            _cx: &mut gpui_kit::Context<Self>,
        ) -> impl IntoElement {
            let changes = self.changes.clone();
            div().p(px(20.)).w(px(240.)).child(linear_slider(
                "linear-probe",
                self.value,
                true,
                0.01,
                None,
                move |_, _| changes.set(changes.get() + 1),
            ))
        }
    }

    /// An unknown or mixed reading has no baseline: wheel travel and horizontal
    /// trackpad pans must not write a value, even when the slider is enabled.
    #[gpui_kit::test]
    fn linear_slider_with_no_value_ignores_wheel_travel(cx: &mut gpui_kit::TestAppContext) {
        let changes = Rc::new(Cell::new(0));
        let (_, cx) = cx.add_window_view(|_, _| LinearSliderView {
            value: None,
            changes: changes.clone(),
        });
        cx.update(|window, cx| window.render_frame(cx));
        let bounds = cx.update(|window, _| window.find("linear-probe").bounds());
        assert!(
            bounds.size.width > px(0.),
            "the linear slider must lay out: {bounds:?}"
        );
        let position = bounds.center();
        cx.simulate_mouse_move(position, None, Modifiers::default());
        for delta in [
            ScrollDelta::Lines(point(1., 0.)),
            ScrollDelta::Lines(point(-1., 0.)),
            ScrollDelta::Pixels(point(px(30.), px(0.))),
            ScrollDelta::Pixels(point(px(-30.), px(0.))),
        ] {
            cx.simulate_event(ScrollWheelEvent {
                position,
                delta,
                modifiers: Modifiers::default(),
                touch_phase: TouchPhase::Moved,
            });
        }
        assert_eq!(
            changes.get(),
            0,
            "wheel travel over an unknown reading must not invent a 0% baseline"
        );
    }
}
