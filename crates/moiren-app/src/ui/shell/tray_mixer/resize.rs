//! Width-only resize for the borderless Win32 tray popup. Its tool-window
//! style has no sizing frame; GPUI already captures the mouse on a press.
use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::prelude::*;
use gpui_kit::*;
use windows::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::ClientToScreen,
    UI::WindowsAndMessaging::{
        GetClientRect, GetWindowRect, SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos,
    },
};

use super::{MIN_WIDTH, native, theme};

#[derive(Clone, Copy)]
pub(super) enum Side {
    Left,
    Right,
}

#[derive(Clone, Copy)]
pub(super) struct Drag {
    side: Side,
    outer: RECT,
    start: Bounds<Pixels>,
    work: Bounds<Pixels>,
    pointer_x: Pixels,
}

impl Drag {
    fn bounds_at(self, pointer_x: Pixels) -> Bounds<Pixels> {
        let delta = pointer_x - self.pointer_x;
        let (available, requested) = match self.side {
            Side::Left => (
                self.start.right() - self.work.left(),
                self.start.size.width - delta,
            ),
            Side::Right => (
                self.work.right() - self.start.left(),
                self.start.size.width + delta,
            ),
        };
        let width = requested.max(px(MIN_WIDTH)).min(available);
        let left = match self.side {
            Side::Left => self.start.right() - width,
            Side::Right => self.start.left(),
        };
        Bounds::new(
            point(left, self.start.top()),
            size(width, self.start.size.height),
        )
    }
}

pub(super) fn edge(side: Side, drag: &Rc<Cell<Option<Drag>>>) -> impl IntoElement {
    let drag = drag.clone();
    let edge = div()
        .id(match side {
            Side::Left => "tray-resize-left",
            Side::Right => "tray-resize-right",
        })
        .absolute()
        .top_0()
        .bottom_0()
        .w(px(theme::SPACE_1_5))
        .cursor_ew_resize()
        .occlude()
        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
            if let Some(start) = begin(side, event.position.x, window, cx) {
                drag.set(Some(start));
                cx.stop_propagation();
            }
        });
    match side {
        Side::Left => edge.left_0(),
        Side::Right => edge.right_0(),
    }
}

pub(super) fn capture(drag: &Rc<Cell<Option<Drag>>>) -> impl IntoElement {
    let drag = drag.clone();
    canvas(
        |_, _, _| {},
        move |_, (), window, _| {
            let moving = drag.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture
                    && let Some(drag) = moving.get()
                {
                    if event.pressed_button == Some(MouseButton::Left) {
                        apply(drag, event.position.x, window, cx);
                        cx.stop_propagation();
                    } else {
                        moving.set(None);
                    }
                }
            });
            let released = drag.clone();
            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture
                    && event.button == MouseButton::Left
                    && let Some(drag) = released.take()
                {
                    apply(drag, event.position.x, window, cx);
                    cx.stop_propagation();
                }
            });
        },
    )
    .absolute()
    .size(px(0.))
}

#[allow(unsafe_code)]
fn client_origin(hwnd: HWND) -> Option<POINT> {
    let mut origin = POINT::default();
    // SAFETY: hwnd is a live popup on this thread; origin is writable.
    unsafe { ClientToScreen(hwnd, &mut origin) }
        .as_bool()
        .then_some(origin)
}

#[allow(unsafe_code)]
fn begin(side: Side, local_x: Pixels, window: &Window, cx: &App) -> Option<Drag> {
    let hwnd = native::hwnd(window)?;
    let origin = client_origin(hwnd)?;
    let mut outer = RECT::default();
    let mut client = RECT::default();
    // SAFETY: both rects are writable, and hwnd belongs to the live window.
    unsafe {
        GetWindowRect(hwnd, &mut outer).ok()?;
        GetClientRect(hwnd, &mut client).ok()?;
    }
    let scale = window.scale_factor();
    let logical = |device| px(device as f32 / scale);
    let start = Bounds::new(
        point(logical(origin.x), logical(origin.y)),
        size(logical(client.right), logical(client.bottom)),
    );
    Some(Drag {
        side,
        outer,
        start,
        work: window.display(cx)?.visible_bounds(),
        pointer_x: start.left() + local_x,
    })
}

#[allow(unsafe_code)]
fn apply(drag: Drag, local_x: Pixels, window: &Window, cx: &App) {
    let Some(origin) = native::hwnd(window).and_then(client_origin) else {
        return;
    };
    let scale = window.scale_factor();
    // Input is client-relative; left-edge dragging moves that origin. Apply
    // changes to the outer rectangle so its invisible frame doesn't steal
    // space from the client area at fractional DPI.
    let requested = drag.bounds_at(px(origin.x as f32 / scale) + local_x);
    let device = |value: Pixels| (f32::from(value) * scale).round() as i32;
    let left = drag.outer.left + device(requested.left() - drag.start.left());
    let right = drag.outer.right + device(requested.right() - drag.start.right());
    let top = drag.outer.top;
    let height = drag.outer.bottom - top;
    // SetWindowPos sends WM_MOVE/WM_SIZE synchronously into GPUI. Run it
    // after input dispatch, with neither the app nor the window borrowed.
    window
        .spawn(cx, async move |cx| {
            let Ok(Some(hwnd)) = cx.update(|window, _| native::hwnd(window)) else {
                return;
            };
            // SAFETY: the HWND belongs to this live popup on the current UI
            // thread. The update above verifies the window before the Win32 call.
            if let Err(error) = unsafe {
                SetWindowPos(
                    hwnd,
                    None,
                    left,
                    top,
                    right - left,
                    height,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                )
            } {
                log::warn!(target: "moiren::app", "resizing tray mixer: {error}");
            }
        })
        .detach();
}

#[cfg(test)]
mod tests {
    use super::{Drag, Side};
    use gpui_kit::{Bounds, point, px, size};

    #[cfg(feature = "gpui-test")]
    #[test]
    #[ignore = "opens a disposable native tray popup without audio devices"]
    fn native_tray_edge_drag_preserves_height_and_reopens_at_the_new_width() {
        use crate::ui::shell::test_harness::{finish_service, initial_projection, spawn_service};
        use crate::ui::shell::{ActionAssets, UiState, desktop, register_fonts};
        use crate::ui::tray::TrayAnchor;
        use gpui_kit::{
            AppContext, InputEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
        };
        use std::sync::{Arc, Mutex};
        use std::time::{Duration, Instant};

        let runtime = spawn_service();
        let handle = runtime.handle();
        let snapshot = initial_projection(&handle);
        let result = Arc::new(Mutex::new(None));
        let completion = result.clone();
        gpui_kit::application()
            .with_assets(ActionAssets)
            .run(move |cx| {
                gpui_kit::init(cx);
                register_fonts(cx).unwrap();
                let state = cx.new(|_| UiState::new(handle, snapshot));
                let desktop = cx.new(|cx| {
                    let mut desktop = desktop::Desktop::new(state, None, cx);
                    desktop.state_path = None;
                    desktop
                });
                let anchor = TrayAnchor {
                    x: 512.,
                    y: 240.,
                    width: 1.,
                    height: 1.,
                };
                desktop
                    .update(cx, |desktop, cx| desktop.toggle_mixer_flyout(&anchor, cx))
                    .unwrap();
                cx.spawn(async move |cx| {
                    let checked: anyhow::Result<()> = async {
                        let window = cx.update(|cx| cx.windows()[0]);
                        for side in [Side::Right, Side::Left] {
                            let start = window.update(cx, |_, window, cx| {
                                window.draw(cx).clear(cx);
                                let start = window.bounds();
                                let x = match side {
                                    Side::Left => px(3.),
                                    Side::Right => start.size.width - px(3.),
                                };
                                let press = point(x, start.size.height / 2.);
                                let release = press
                                    + point(
                                        px(match side {
                                            Side::Left => -32.,
                                            Side::Right => 32.,
                                        }),
                                        px(0.),
                                    );
                                window.dispatch_event(
                                    MouseDownEvent {
                                        position: press,
                                        button: MouseButton::Left,
                                        click_count: 1,
                                        ..Default::default()
                                    }
                                    .to_platform_input(),
                                    cx,
                                );
                                window.dispatch_event(
                                    MouseMoveEvent {
                                        position: release,
                                        pressed_button: Some(MouseButton::Left),
                                        ..Default::default()
                                    }
                                    .to_platform_input(),
                                    cx,
                                );
                                window.dispatch_event(
                                    MouseUpEvent {
                                        position: release,
                                        button: MouseButton::Left,
                                        click_count: 1,
                                        ..Default::default()
                                    }
                                    .to_platform_input(),
                                    cx,
                                );
                                start
                            })?;
                            let deadline = Instant::now() + Duration::from_secs(2);
                            let resized = loop {
                                let current = window.update(cx, |_, window, _| window.bounds())?;
                                if (current.size.width - start.size.width - px(32.)).abs() < px(1.)
                                {
                                    break current;
                                }
                                anyhow::ensure!(
                                    Instant::now() < deadline,
                                    "drag did not resize: {start:?} → {current:?}"
                                );
                                cx.background_executor()
                                    .timer(Duration::from_millis(10))
                                    .await;
                            };
                            anyhow::ensure!(
                                resized.top() == start.top() && resized.bottom() == start.bottom()
                            );
                            match side {
                                Side::Left => anyhow::ensure!(
                                    (resized.right() - start.right()).abs() < px(1.)
                                ),
                                Side::Right => anyhow::ensure!(resized.left() == start.left()),
                            }
                        }
                        let width = window.update(cx, |_, window, cx| -> anyhow::Result<_> {
                            if let Some(path) = std::env::var_os("MOIREN_CAPTURE_TRAY") {
                                window.draw(cx).clear(cx);
                                window
                                    .render_to_image()?
                                    .save(std::path::PathBuf::from(path))?;
                            }
                            Ok(window.bounds().size.width)
                        })??;
                        cx.update(|cx| {
                            desktop
                                .update(cx, |desktop, cx| desktop.toggle_mixer_flyout(&anchor, cx))
                        })?;
                        cx.update(|cx| {
                            desktop
                                .update(cx, |desktop, cx| desktop.toggle_mixer_flyout(&anchor, cx))
                        })?;
                        let reopened = cx.update(|cx| cx.windows()[0]);
                        anyhow::ensure!(reopened != window);
                        let reopened =
                            reopened.update(cx, |_, window, _| window.bounds().size.width)?;
                        anyhow::ensure!((reopened - width).abs() < px(1.));
                        Ok(())
                    }
                    .await;
                    *completion.lock().unwrap() = Some(checked);
                    cx.update(|cx| cx.quit());
                })
                .detach();
            });
        finish_service(runtime);
        result
            .lock()
            .unwrap()
            .take()
            .expect("native test completed")
            .unwrap();
    }

    #[test]
    fn tray_edges_keep_the_opposite_edge_and_clamp_to_the_work_area() {
        let start = Bounds::new(point(px(-430.), px(330.)), size(px(400.), px(388.)));
        let work = Bounds::new(point(px(-900.), px(0.)), size(px(900.), px(718.)));
        let left = Drag {
            side: Side::Left,
            outer: Default::default(),
            start,
            work,
            pointer_x: px(-426.),
        };
        let right = Drag {
            side: Side::Right,
            pointer_x: px(-34.),
            ..left
        };
        assert_eq!(left.bounds_at(left.pointer_x), start);
        assert_eq!(right.bounds_at(right.pointer_x), start);
        let expanded = left.bounds_at(px(-1000.));
        assert_eq!(expanded.left(), work.left());
        assert_eq!(expanded.right(), start.right());
        assert_eq!(expanded.bottom(), start.bottom());
        let expanded = right.bounds_at(px(100.));
        assert_eq!(expanded.left(), start.left());
        assert_eq!(expanded.right(), work.right());
        assert_eq!(expanded.size.height, start.size.height);
        assert_eq!(left.bounds_at(px(-250.)).size.width, px(super::MIN_WIDTH));
        assert_eq!(right.bounds_at(px(-300.)).size.width, px(super::MIN_WIDTH));
    }
}
