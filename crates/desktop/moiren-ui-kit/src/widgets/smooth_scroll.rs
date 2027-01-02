//! Smooth wheel scrolling for any scroll container driven by a [`ScrollbarHandle`].
//!
//! GPUI's scroll containers apply discrete wheel deltas synchronously in their
//! own Bubble-phase listener. [`SmoothScroll`] wraps such a container without
//! touching that listener: a Capture-phase probe records the offset before the
//! container's listener runs, and a Bubble-phase handler (registered before the
//! child paints, so reverse Bubble order runs it after every container
//! listener) measures the displacement the native listener just wrote, writes
//! the offset back, and feeds the displacement into [`SmoothScrollState`].
//! [`drive_smooth_scroll`] then animates toward the target one frame at a time.
//!
//! Precise deltas (trackpads), reduced motion and `enabled(false)` keep the
//! native immediate path untouched. Children that consume the wheel
//! (`on_scroll_wheel` plus `stop_propagation`, such as faders) stop the whole
//! chain, so their semantics and nested-container behavior are preserved. The
//! conversion from wheel lines to pixels, axis mapping and
//! `restrict_scroll_to_axis` all stay in the native listener; this wrapper
//! only measures its result.
//!
//! Mount this element outside cached panels (`cached()`), next to the scrollbar
//! overlay: a cached splice replays its baked frame without registering fresh
//! listeners or hitboxes for its children, so the wrapper must paint every
//! frame. The element is transparent to layout and paint; it adds a `Normal`
//! hitbox over the child's bounds and the two wheel listeners.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::base::ScrollbarHandle;
use gpui_kit::{
    AnyElement, App, Bounds, DispatchPhase, Element, ElementId, EntityId, GlobalElementId, Hitbox,
    HitboxBehavior, InspectorElementId, IntoElement, LayoutId, Pixels, Point, ScrollWheelEvent,
    Window, point, px,
};

use super::scroll_physics::{SmoothScrollState, drive_smooth_scroll};

/// Wraps a scroll container so discrete mouse-wheel steps animate smoothly.
///
/// `handle` must be the child scroll container's handle. See the module docs
/// for the interception contract and the cached-panel layering rule.
pub struct SmoothScroll {
    id: ElementId,
    handle: Rc<dyn ScrollbarHandle>,
    child: AnyElement,
    enabled: bool,
    notify: Option<EntityId>,
}

impl SmoothScroll {
    /// Wraps `child` (a scroll container tracked by `handle`) with smoothing.
    pub fn new<H: ScrollbarHandle + Clone>(
        id: impl Into<ElementId>,
        handle: &H,
        child: impl IntoElement,
    ) -> Self {
        Self {
            id: id.into(),
            handle: Rc::new(handle.clone()),
            child: child.into_any_element(),
            enabled: true,
            notify: None,
        }
    }

    /// Disables smoothing, restoring the native immediate wheel path while
    /// keeping the same element (and state key) in the tree.
    pub fn enabled(mut self, on: bool) -> Self {
        self.enabled = on;
        self
    }

    /// Also notifies `view` on every animation frame.
    ///
    /// Useful when this wrapper sits outside a cached panel whose cache owner
    /// is a different view (the panel host observes that owner): notifying only
    /// the currently rendering view repaints the wrapper and overlay, while the
    /// owner still needs the offset change so the cached panel rebuilds.
    pub fn notify_on_frame(mut self, view: EntityId) -> Self {
        self.notify = Some(view);
        self
    }
}

#[derive(Default)]
struct State {
    smooth: Rc<RefCell<SmoothScrollState>>,
    /// The offset this wrapper last wrote to the handle. Any mismatch with
    /// the handle is an external change and wins over the running animation.
    applied: Point<Pixels>,
    /// Offset sampled in Capture before the container's own listener runs.
    before: Option<Point<Pixels>>,
    max_offset: Point<Pixels>,
}

#[doc(hidden)]
pub struct SmoothScrollPrepaintState {
    state: Rc<RefCell<State>>,
    hitbox: Hitbox,
}

impl IntoElement for SmoothScroll {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for SmoothScroll {
    type RequestLayoutState = ();
    type PrepaintState = SmoothScrollPrepaintState;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let state = window.with_element_state(
            id.expect("SmoothScroll has an id"),
            |state: Option<Rc<RefCell<State>>>, _| {
                let state = state.unwrap_or_default();
                (state.clone(), state)
            },
        );
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        self.child.prepaint(window, cx);
        SmoothScrollPrepaintState { state, hitbox }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let state = prepaint.state.clone();
        let hitbox = prepaint.hitbox.id;
        let handle = self.handle.clone();
        let view = window.current_view();
        let enabled = self.enabled;
        let notify = self.notify;

        // Capture runs in registration order, so this probe sees the offset
        // before the container's own Bubble listener applies the native delta.
        let capture_state = state.clone();
        let capture_handle = handle.clone();
        window.on_mouse_event(move |_: &ScrollWheelEvent, phase, window, _| {
            if phase == DispatchPhase::Capture && hitbox.should_handle_scroll(window) {
                capture_state.borrow_mut().before = Some(capture_handle.offset());
            }
        });

        // Registered before the child paints, so reverse Bubble order runs
        // this after every container listener inside the child.
        let bubble_state = state.clone();
        let bubble_handle = handle.clone();
        window.on_mouse_event(move |event: &ScrollWheelEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || !hitbox.should_handle_scroll(window) {
                return;
            }
            let mut state = bubble_state.borrow_mut();
            if !enabled || event.delta.precise() || cx.reduce_motion() {
                state.before = None;
                state.smooth.borrow_mut().cancel();
                return;
            }
            let Some(before) = state.before.take() else {
                return;
            };
            let now = cx.background_executor().now();
            // The native listener has already mapped the wheel delta to pixels
            // and applied the container's axes; measure its result.
            let applied = bubble_handle.offset() - before;
            // A container that could not move on this axis — an unmounted
            // nested list, or an axis that does not scroll — applied nothing:
            // leave the native result alone and stay idle.
            if applied == Point::default() {
                return;
            }
            {
                let mut smooth = state.smooth.borrow_mut();
                smooth.set_max_offset(now, state.max_offset);
                smooth.update(now, applied, before);
            }
            bubble_handle.set_offset(before);
            state.applied = before;
            // A cache owner may have captured the transient native jump (its
            // notify_owner listener runs between the container listener and
            // this one). Announce the reverted offset so the panel key records
            // `before`, not the jump, even if the first frame lands directly on
            // the animation's destination.
            cx.notify(view);
            if state.smooth.borrow().is_active() {
                let drive_state = bubble_state.clone();
                let drive_handle = bubble_handle.clone();
                drive_smooth_scroll(
                    state.smooth.clone(),
                    view,
                    window,
                    move |position, _window, cx| {
                        let mut state = drive_state.borrow_mut();
                        // Programmatic offsets, scrollbar drags and edge clamps
                        // are external: the animation yields to them.
                        if drive_handle.offset() != state.applied {
                            state.smooth.borrow_mut().cancel();
                            return;
                        }
                        drive_handle.set_offset(position);
                        state.applied = position;
                        if let Some(view) = notify {
                            cx.notify(view);
                        }
                    },
                );
            }
        });

        self.child.paint(window, cx);

        let content = handle.content_size();
        let viewport = handle.viewport_bounds().size;
        let mut state = state.borrow_mut();
        state.max_offset = point(
            (content.width - viewport.width).max(px(0.)),
            (content.height - viewport.height).max(px(0.)),
        );
    }
}

#[cfg(all(test, feature = "gpui-test"))]
mod tests {
    use std::time::Duration;

    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{
        Context, InteractiveElement as _, IntoElement, ParentElement as _, Point, Render,
        ScrollDelta, ScrollHandle, StatefulInteractiveElement as _, Styled as _, TestAppContext,
        VisualTestContext, Window, div, point, px,
    };

    use super::SmoothScroll;
    use crate::observe::TestObserve as _;

    const AREA: &str = "smooth-scroll-area";

    struct ScrollView {
        handle: ScrollHandle,
        enabled: bool,
    }

    impl Render for ScrollView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(
                SmoothScroll::new(
                    "smooth-scroll-test",
                    &self.handle,
                    div()
                        .id(AREA)
                        .gpui_test_observe()
                        .w(px(100.))
                        .h(px(100.))
                        .overflow_y_scroll()
                        .track_scroll(&self.handle)
                        .child(div().w_full().h(px(1000.))),
                )
                .enabled(self.enabled),
            )
        }
    }

    struct StopChildView {
        handle: ScrollHandle,
    }

    impl Render for StopChildView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(SmoothScroll::new(
                "smooth-scroll-stop-test",
                &self.handle,
                div()
                    .id("smooth-scroll-stop-area")
                    .gpui_test_observe()
                    .w(px(100.))
                    .h(px(100.))
                    .overflow_y_scroll()
                    .track_scroll(&self.handle)
                    .child(
                        div()
                            .id("smooth-scroll-stop-child")
                            .w_full()
                            .h(px(1000.))
                            .on_scroll_wheel(|_, _, cx| cx.stop_propagation()),
                    ),
            ))
        }
    }

    struct HorizontalView {
        handle: ScrollHandle,
        enabled: bool,
    }

    impl Render for HorizontalView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(
                SmoothScroll::new(
                    "smooth-scroll-horizontal-test",
                    &self.handle,
                    div()
                        .id("smooth-scroll-horizontal-area")
                        .gpui_test_observe()
                        .w(px(100.))
                        .h(px(100.))
                        .overflow_x_scroll()
                        .track_scroll(&self.handle)
                        .child(div().w(px(1000.)).h_full()),
                )
                .enabled(self.enabled),
            )
        }
    }

    fn wheel_lines(cx: &mut VisualTestContext, y: f32) {
        cx.update(|window, cx| {
            window.scroll(AREA, ScrollDelta::Lines(point(0., y)), cx);
        });
    }

    fn next_frame(cx: &mut VisualTestContext, elapsed_ms: u64) -> usize {
        cx.executor()
            .advance_clock(Duration::from_millis(elapsed_ms));
        cx.update(|window, cx| window.simulate_next_frame(cx))
    }

    #[gpui_kit::test]
    fn wheel_scroll_animates_and_settles_without_more_frames(cx: &mut TestAppContext) {
        let handle = ScrollHandle::new();
        let (_, cx) = cx.add_window_view({
            let handle = handle.clone();
            move |_, _| ScrollView {
                handle,
                enabled: true,
            }
        });
        let line_height = cx.update(|window, _| window.line_height());
        cx.update(|window, cx| window.render_frame(cx));

        wheel_lines(cx, -2.);
        assert_eq!(handle.offset().y, px(0.), "the native jump must be undone");

        let ran = next_frame(cx, 16);
        assert!(ran >= 1, "the wheel step must request an animation frame");
        let after_first_frame = handle.offset().y;
        assert!(after_first_frame < px(0.));
        assert!(after_first_frame > -2. * line_height);

        for _ in 0..30 {
            next_frame(cx, 16);
        }
        assert_eq!(handle.offset().y, -2. * line_height);

        let ran = cx.update(|window, cx| window.simulate_next_frame(cx));
        assert_eq!(ran, 0, "a settled scroll must not request more frames");
    }

    #[gpui_kit::test]
    fn repeated_wheel_steps_extend_the_same_animation(cx: &mut TestAppContext) {
        let handle = ScrollHandle::new();
        let (_, cx) = cx.add_window_view({
            let handle = handle.clone();
            move |_, _| ScrollView {
                handle,
                enabled: true,
            }
        });
        let line_height = cx.update(|window, _| window.line_height());
        cx.update(|window, cx| window.render_frame(cx));

        for _ in 0..2 {
            wheel_lines(cx, -1.);
            next_frame(cx, 20);
        }
        for _ in 0..30 {
            next_frame(cx, 16);
        }
        assert_eq!(handle.offset().y, -2. * line_height);
    }

    #[gpui_kit::test]
    fn reduced_motion_applies_wheel_scroll_immediately(cx: &mut TestAppContext) {
        let handle = ScrollHandle::new();
        let (_, cx) = cx.add_window_view({
            let handle = handle.clone();
            move |_, _| ScrollView {
                handle,
                enabled: true,
            }
        });
        cx.update(|_, cx| cx.set_reduce_motion(true));
        let line_height = cx.update(|window, _| window.line_height());
        cx.update(|window, cx| window.render_frame(cx));

        wheel_lines(cx, -2.);
        assert_eq!(handle.offset().y, -2. * line_height);
        let ran = cx.update(|window, cx| window.simulate_next_frame(cx));
        assert_eq!(
            ran, 0,
            "reduced motion must not schedule an animation frame"
        );
    }

    #[gpui_kit::test]
    fn precise_scroll_deltas_apply_immediately_without_animation(cx: &mut TestAppContext) {
        let handle = ScrollHandle::new();
        let (_, cx) = cx.add_window_view({
            let handle = handle.clone();
            move |_, _| ScrollView {
                handle,
                enabled: true,
            }
        });
        cx.update(|window, cx| window.render_frame(cx));

        cx.update(|window, cx| {
            window.scroll(AREA, ScrollDelta::Pixels(point(px(0.), px(-30.))), cx);
        });
        assert_eq!(handle.offset().y, px(-30.));
        let ran = cx.update(|window, cx| window.simulate_next_frame(cx));
        assert_eq!(
            ran, 0,
            "precise deltas must not schedule an animation frame"
        );
    }

    #[gpui_kit::test]
    fn programmatic_offset_change_cancels_the_animation(cx: &mut TestAppContext) {
        let handle = ScrollHandle::new();
        let (_, cx) = cx.add_window_view({
            let handle = handle.clone();
            move |_, _| ScrollView {
                handle,
                enabled: true,
            }
        });
        cx.update(|window, cx| window.render_frame(cx));

        wheel_lines(cx, -2.);
        next_frame(cx, 16);
        assert!(handle.offset().y < px(0.));

        handle.set_offset(Point::default());
        next_frame(cx, 16);
        assert_eq!(handle.offset(), Point::default());
        next_frame(cx, 16);
        assert_eq!(handle.offset(), Point::default());
        let ran = cx.update(|window, cx| window.simulate_next_frame(cx));
        assert_eq!(
            ran, 0,
            "the cancelled animation must stop requesting frames"
        );
    }

    #[gpui_kit::test]
    fn child_stopping_wheel_propagation_keeps_the_container_still(cx: &mut TestAppContext) {
        let handle = ScrollHandle::new();
        let (_, cx) = cx.add_window_view({
            let handle = handle.clone();
            move |_, _| StopChildView { handle }
        });
        cx.update(|window, cx| window.render_frame(cx));

        cx.update(|window, cx| {
            window.scroll(
                "smooth-scroll-stop-area",
                ScrollDelta::Lines(point(0., -2.)),
                cx,
            );
        });
        assert_eq!(handle.offset(), Point::default());
        let ran = cx.update(|window, cx| window.simulate_next_frame(cx));
        assert_eq!(ran, 0);
    }

    #[gpui_kit::test]
    fn horizontal_container_animates_vertical_wheel_like_native(cx: &mut TestAppContext) {
        let native_handle = ScrollHandle::new();
        let native_offset = {
            let (_, cx) = cx.add_window_view({
                let handle = native_handle.clone();
                move |_, _| HorizontalView {
                    handle,
                    enabled: false,
                }
            });
            cx.update(|window, cx| window.render_frame(cx));
            cx.update(|window, cx| {
                window.scroll(
                    "smooth-scroll-horizontal-area",
                    ScrollDelta::Lines(point(0., -2.)),
                    cx,
                );
            });
            native_handle.offset()
        };
        assert!(
            native_offset.x < px(0.),
            "a vertical wheel scrolls a horizontal-only container natively"
        );
        assert_eq!(native_offset.y, px(0.));

        let handle = ScrollHandle::new();
        let (_, cx) = cx.add_window_view({
            let handle = handle.clone();
            move |_, _| HorizontalView {
                handle,
                enabled: true,
            }
        });
        cx.update(|window, cx| window.render_frame(cx));
        cx.update(|window, cx| {
            window.scroll(
                "smooth-scroll-horizontal-area",
                ScrollDelta::Lines(point(0., -2.)),
                cx,
            );
        });
        assert_eq!(handle.offset(), Point::default());
        for _ in 0..30 {
            next_frame(cx, 16);
        }
        assert_eq!(handle.offset(), native_offset);
    }
}
