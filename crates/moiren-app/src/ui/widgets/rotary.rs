//! Relative rotary interaction over the shared slider editing kernel.

use gpui_kit::prelude::*;
use gpui_kit::*;
use moiren_i18n::t;

use super::scroll_step::{ScrollGesture, scroll_gesture};
use crate::ui::{editors::SliderSlot, observe::TestObserve, theme};

const SWEEP: f32 = 180.;
const FINE_SENSITIVITY: f32 = 0.2;
const SIZE: f32 = 40.;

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
        let mut path = PathBuilder::stroke(px(2. * scale));
        path.move_to(at(from, 17.));
        for i in 1..=24 {
            path.line_to(at(from + (to - from) * i as f32 / 24., 17.));
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, color);
        }
    };
    arc(0., 1., theme::BORDER_STRONG, window);
    if value != neutral {
        arc(
            neutral.min(value),
            neutral.max(value),
            theme::TEXT_MUTED,
            window,
        );
    }
    let disk_radius = px(12. * scale);
    let disk = Bounds::new(
        center - point(disk_radius, disk_radius),
        size(disk_radius * 2., disk_radius * 2.),
    );
    window.paint_quad(quad(
        disk,
        disk_radius,
        theme::controls::RAISED,
        px(scale),
        theme::BORDER_STRONG,
        BorderStyle::Solid,
    ));
    let mut indicator = PathBuilder::stroke(px(2. * scale));
    indicator.move_to(at(value, 4.));
    indicator.line_to(at(value, 10.));
    if let Ok(path) = indicator.build() {
        window.paint_path(path, theme::TEXT);
    }
    let tick = at(neutral, 19.);
    let unit = px(scale);
    window.paint_quad(fill(
        Bounds::new(tick - point(unit, unit), size(unit * 2., unit * 2.)),
        theme::TEXT_FAINT,
    ));
}
