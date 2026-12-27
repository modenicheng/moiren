//! Relative rotary interaction over the shared slider editing kernel.

use gpui_kit::prelude::*;
use gpui_kit::*;
use moiren_i18n::t;

use super::scroll_step::{ScrollGesture, scroll_gesture};
use crate::ui::{editors::SliderSlot, observe::TestObserve, theme};

const SWEEP: f32 = 180.;
const FINE_SENSITIVITY: f32 = 0.2;
const SIZE: f32 = 40.;

// --- Painted geometry, in the knob's own units and scaled by its bounds -----

/// The arc's and the indicator's stroke width.
const STROKE_W: f32 = 2.;
/// The arc the value sweeps, and the neutral tick just outside it.
const ARC_RADIUS: f32 = 17.;
const NEUTRAL_TICK_RADIUS: f32 = 19.;
/// The neutral tick is a square of this side, centered on its radius point.
const NEUTRAL_TICK_SIDE: f32 = 2.;
/// The knob disk: its radius and its hairline border.
const DISK_RADIUS: f32 = 12.;
const DISK_BORDER: f32 = 1.;
/// The indicator line runs between these two radii from the center.
const INDICATOR_INNER: f32 = 4.;
const INDICATOR_OUTER: f32 = 10.;

#[derive(Clone)]
struct RotaryDrag(EntityId);

impl Render for RotaryDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

pub(crate) fn rotary(id: String, slot: &SliderSlot, neutral: f32, cx: &App) -> impl IntoElement {
    let state = slot.state.clone();
    let identity = state.entity_id();
    let value = state.read(cx).value().end();
    let origin = slot.rotary_press.clone();
    let behavior = slot.behavior.clone();
    let dragging = slot.dragging.clone();
    let release = {
        let state = state.clone();
        let dragging = dragging.clone();
        let origin = origin.clone();
        move |_: &MouseUpEvent, _: &mut Window, cx: &mut App| {
            origin.set(None);
            if dragging.get() {
                state.update(cx, |state, cx| {
                    cx.emit(base::slider::SliderEvent::Release(state.value()))
                });
            }
        }
    };
    div()
        .id(id)
        .size(px(SIZE))
        .flex_none()
        .rounded_full()
        .cursor(CursorStyle::ResizeUpDown)
        .on_mouse_down(MouseButton::Left, {
            let origin = origin.clone();
            let state = state.clone();
            let behavior = behavior.clone();
            move |event, window, cx| {
                if event.click_count >= 2 {
                    origin.set(None);
                    (behavior.commit)(behavior.reset, window, cx);
                } else {
                    origin.set(Some((event.position.y, state.read(cx).value().end())));
                }
            }
        })
        .on_drag(RotaryDrag(identity), move |_, _, _, cx| {
            cx.new(|_| RotaryDrag(identity))
        })
        .on_drag_move(move |event: &DragMoveEvent<RotaryDrag>, window, cx| {
            if event.drag(cx).0 != identity {
                return;
            }
            let Some((last_y, current)) = origin.get() else {
                return;
            };
            let sensitivity = if event.event.modifiers.shift {
                FINE_SENSITIVITY
            } else {
                1.
            };
            let next_y = event.event.position.y;
            let value = (current + f32::from(last_y - next_y) / SWEEP * sensitivity).clamp(0., 1.);
            origin.set(Some((next_y, value)));
            state.update(cx, |state, cx| {
                if value != state.value().end() {
                    state.set_value(value, window, cx);
                    cx.emit(base::slider::SliderEvent::Change(state.value()));
                }
            });
        })
        .on_mouse_up(MouseButton::Left, release.clone())
        .on_mouse_up_out(MouseButton::Left, release)
        .on_scroll_wheel({
            let state = slot.state.clone();
            move |event, window, cx| {
                // A knob is round: it reads vertical wheel/pinch travel only,
                // whatever parameter it edits (a pan knob included), and it
                // never takes Shift+wheel. Anything else stays unconsumed.
                let Some(gesture) =
                    scroll_gesture(&event.delta, Axis::Vertical, SWEEP, &event.modifiers)
                else {
                    return;
                };
                cx.stop_propagation();
                let current = state.read(cx).value().end();
                let value = match gesture {
                    ScrollGesture::Notch(n) => (behavior.step)(current, n),
                    ScrollGesture::Pan(delta) => (current + delta).clamp(0., 1.),
                };
                if value != current {
                    (behavior.commit)(value, window, cx);
                }
            }
        })
        .tooltip(|window, cx| {
            component::tooltip::Tooltip::new(
                t!("Drag or scroll to adjust · double-click to reset").into_owned(),
            )
            .build(window, cx)
        })
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| paint_rotary(bounds, value, neutral, window),
            )
            .size_full(),
        )
        .gpui_test_observe()
}

pub(crate) fn paint_rotary(bounds: Bounds<Pixels>, value: f32, neutral: f32, window: &mut Window) {
    let scale = f32::from(bounds.size.width.min(bounds.size.height)) / SIZE;
    let center = bounds.center();
    let at = |fraction: f32, radius: f32| {
        let angle = (fraction - 0.5) * std::f32::consts::PI * 1.5;
        center
            + point(
                px(radius * angle.sin() * scale),
                px(-radius * angle.cos() * scale),
            )
    };
    let arc = |from: f32, to: f32, color: Hsla, window: &mut Window| {
        let mut path = PathBuilder::stroke(px(STROKE_W * scale));
        path.move_to(at(from, ARC_RADIUS));
        for i in 1..=24 {
            path.line_to(at(from + (to - from) * i as f32 / 24., ARC_RADIUS));
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, color);
        }
    };
    arc(0., 1., theme::border::STRONG, window);
    if value != neutral {
        arc(
            neutral.min(value),
            neutral.max(value),
            theme::fg::SECONDARY,
            window,
        );
    }
    let disk_radius = px(DISK_RADIUS * scale);
    let disk = Bounds::new(
        center - point(disk_radius, disk_radius),
        size(disk_radius * 2., disk_radius * 2.),
    );
    window.paint_quad(quad(
        disk,
        disk_radius,
        theme::surface::RAISED,
        px(DISK_BORDER * scale),
        theme::border::STRONG,
        BorderStyle::Solid,
    ));
    let mut indicator = PathBuilder::stroke(px(STROKE_W * scale));
    indicator.move_to(at(value, INDICATOR_INNER));
    indicator.line_to(at(value, INDICATOR_OUTER));
    if let Ok(path) = indicator.build() {
        window.paint_path(path, theme::fg::PRIMARY);
    }
    let tick = at(neutral, NEUTRAL_TICK_RADIUS);
    // Half the tick's side, so the square centers on its radius point.
    let half = px(NEUTRAL_TICK_SIDE * scale / 2.);
    window.paint_quad(fill(
        Bounds::new(tick - point(half, half), size(half * 2., half * 2.)),
        theme::fg::MUTED,
    ));
}
