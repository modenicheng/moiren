//! Firefox-style overlay scrollbars.
//!
//! The bar never takes layout space: the thumb strip paints on top of the
//! content over a transparent track, appears while scrolling and fades away
//! once the scroll goes idle (`ScrollbarMode::Scrolling`), and widens under
//! the cursor. A container whose content fits shows no bar at all.
//!
//! Layering rule (load-bearing): the overlay must be a *sibling* of the
//! scroll container under a shared `relative` wrapper — never a child of the
//! container. A scroll container translates every child by the current
//! offset during prepaint, so an overlay placed inside it drifts away with
//! the content; as the later sibling it stays pinned (gpui has no z-index,
//! DOM order decides who paints above). For the same reason an overlay never
//! goes inside a cached panel: the cached splice replays paint but not
//! hitboxes, so the thumb would freeze and lose its drag target. Wrap the
//! cached subtree from outside.
//!
//! [`scroll_region`] is the converged form of that arrangement (design 21
//! §3.2): one call assembles the `relative` wrapper, the caller's scroll
//! container and the pinned sibling bar, so mount sites cannot hand-copy the
//! child order wrong. It also wraps the container in a [`SmoothScroll`] so
//! discrete mouse-wheel steps animate; [`scroll_region_unsmoothed`] keeps the
//! native immediate wheel path for surfaces that need it.

use gpui_kit::InteractiveElement;
use gpui_kit::base::{Scrollbar, ScrollbarAxis, ScrollbarHandle, ScrollbarMode, ScrollbarStyles};
use gpui_kit::*;
use std::sync::Arc;

use crate::observe::TestObserve;
use crate::theme;
use crate::widgets::smooth_scroll::SmoothScroll;

/// Hit strip across the content edge. Narrower than the library default
/// (16px) so the bar reads as Firefox's thin overlay, still wide enough to
/// grab on the first try.
const TRACK_WIDTH: f32 = 10.;
/// Thumb width at rest; hover and drag widen it to [`THUMB_ACTIVE_WIDTH`].
const THUMB_WIDTH: f32 = 5.;
const THUMB_ACTIVE_WIDTH: f32 = 8.;
/// Resting gap between the thumb and the content edge.
const THUMB_INSET: f32 = 2.;
const THUMB_RADIUS: f32 = 3.;
/// Shortest thumb, so a long list never collapses the grab target away.
const MIN_THUMB_LENGTH: f32 = 32.;

/// Thumb colors: the neutral grip gray, translucent like Firefox's overlay
/// thumbs. Hover and drag raise alpha instead of shifting hue.
const THUMB: Hsla = Hsla {
    a: 0.4,
    ..theme::border::GRIP
};
const THUMB_HOVER: Hsla = Hsla {
    a: 0.62,
    ..theme::border::GRIP
};
const THUMB_DRAG: Hsla = Hsla {
    a: 0.85,
    ..theme::border::GRIP
};

/// The moiren bar look: transparent tracks, a thin translucent neutral thumb
/// that widens under the cursor and while dragged. Built as the closure the
/// library's [`Scrollbar::styles`] expects so the caller passes it verbatim.
fn scrollbar_styles(scale: f32) -> impl FnOnce(ScrollbarStyles) -> ScrollbarStyles {
    // The tracks never paint (only the thumb shows, Firefox-style), but
    // their width still shapes the hit strip.
    move |s: ScrollbarStyles| {
        let track_width = px(TRACK_WIDTH * scale);
        s.track(|t| t.width(track_width))
            .track_hover(|t| t.width(track_width))
            .track_active(|t| t.width(track_width))
            .thumb(|t| {
                t.bg(THUMB)
                    .width(px(THUMB_WIDTH * scale))
                    .inset(px(THUMB_INSET * scale))
                    .radius(px(THUMB_RADIUS * scale))
                    .min_length(px(MIN_THUMB_LENGTH * scale))
            })
            .thumb_hover(|t| {
                t.bg(THUMB_HOVER)
                    .width(px(THUMB_ACTIVE_WIDTH * scale))
                    .inset(px(THUMB_INSET * scale))
                    .radius(px(THUMB_RADIUS * scale))
                    .min_length(px(MIN_THUMB_LENGTH * scale))
            })
            .thumb_active(|t| {
                t.bg(THUMB_DRAG)
                    .width(px(THUMB_ACTIVE_WIDTH * scale))
                    .inset(px(THUMB_INSET * scale))
                    .radius(px(THUMB_RADIUS * scale))
                    .min_length(px(MIN_THUMB_LENGTH * scale))
            })
    }
}

/// The pinned scrollbar overlay for one scroll container: an `inset_0`
/// absolute element carrying the bar. Append it as the *last* child of the
/// container's `relative` wrapper — the wrapper takes over the container's
/// outer sizing (`flex_1`/`min_h_0`/…), the scroll container fills it with
/// `w_full().h_full()`. The bar hides itself while the content fits, so a
/// container with both axes enabled can carry a both-axis overlay and only
/// ever show the axis that actually overflows.
/// The wheel-notification closure every scroll container that feeds a
/// cached panel carries: scrolling must notify the owning view so the
/// panel's key (which carries the offset) can diff. One line replaces the
/// four-line `let this = ...; move |...| ...` block at every mount site.
pub fn notify_owner<T: 'static>(
    owner: Entity<T>,
) -> impl Fn(&ScrollWheelEvent, &mut Window, &mut App) + 'static {
    move |_, _, cx| owner.update(cx, |_, cx| cx.notify())
}

pub fn overlay_scrollbar(
    handle: &ScrollHandle,
    id: impl Into<ElementId>,
    axis: ScrollbarAxis,
) -> impl IntoElement {
    div().id(id).gpui_test_observe().absolute().inset_0().child(
        // The bar's own element state keys off the full ancestry path,
        // which the overlay's unique id above already makes distinct per
        // container.
        styled_scrollbar(handle, axis, 1.).viewport_from_layout(),
    )
}

/// Shared scrollbar styling for viewports painted directly onto a canvas.
pub fn styled_scrollbar(
    handle: &(impl ScrollbarHandle + Clone),
    axis: ScrollbarAxis,
    scale: f32,
) -> Scrollbar {
    Scrollbar::new(handle)
        .axis(axis)
        .mode(ScrollbarMode::Scrolling)
        .styles(scrollbar_styles(scale))
}

/// The vertical hit strip includes the transparent track around the thumb.
pub fn vertical_scrollbar_track(viewport: Bounds<Pixels>, scale: f32) -> Bounds<Pixels> {
    let width = px(TRACK_WIDTH * scale);
    Bounds::new(
        point(viewport.right() - width, viewport.top()),
        size(width, viewport.size.height),
    )
}

/// The scroll trio as one component (design 21 §3.2): the `relative`
/// wrapper, the caller's scroll container, and the bar overlay pinned above
/// it as the wrapper's *last* child — the sibling order the layering rule
/// at the top of this module exists to protect. `container` arrives fully
/// built: its id, `track_scroll` wiring, `restrict_scroll_to_axis`, wheel
/// notification ([`notify_owner`]) and padding differ per page, so they stay
/// at the call site; chain the wrapper's outer sizing (`.flex_1()`,
/// `.min_h_0()`, fixed widths, …) on the returned div. `id` names the bar's
/// element — keep it byte-stable: caches and tests address the bar by it.
/// The returned wrapper smooths discrete wheel steps; use
/// [`scroll_region_unsmoothed`] to keep the native immediate scroll.
pub fn scroll_region(
    id: impl Into<ElementId>,
    handle: &ScrollHandle,
    axis: ScrollbarAxis,
    container: impl IntoElement,
) -> Div {
    assemble_scroll_region(id.into(), handle, axis, container, true)
}

/// [`scroll_region`] without wheel smoothing: discrete wheel events jump the
/// container immediately, exactly like a bare `overflow_*_scroll()` container.
/// Use it for surfaces that must preserve the platform's raw wheel feel.
pub fn scroll_region_unsmoothed(
    id: impl Into<ElementId>,
    handle: &ScrollHandle,
    axis: ScrollbarAxis,
    container: impl IntoElement,
) -> Div {
    assemble_scroll_region(id.into(), handle, axis, container, false)
}

fn assemble_scroll_region(
    id: ElementId,
    handle: &ScrollHandle,
    axis: ScrollbarAxis,
    container: impl IntoElement,
    smooth: bool,
) -> Div {
    let smooth_id = ElementId::NamedChild(Arc::new(id.clone()), "smooth-scroll".into());
    div()
        .relative()
        .child(SmoothScroll::new(smooth_id, handle, container).enabled(smooth))
        .child(overlay_scrollbar(handle, id, axis))
}

/// Offset clamped against this frame's content size and the handle's
/// measured viewport — the same clamp a scroll container applies at its own
/// prepaint. Render-side consumers that position content from the offset
/// (the matrix page's frozen headers) must read the clamped value: the
/// container clamps only at prepaint, *after* render, so an unclamped read
/// overshoots past the scroll edge and snaps back one frame later — the
/// header rebound this function exists to kill.
pub fn clamped_offset(handle: &ScrollHandle, content: Size<Pixels>) -> Point<Pixels> {
    let viewport = handle.bounds().size;
    let offset = handle.offset();
    point(
        offset
            .x
            .clamp(-(content.width - viewport.width).max(px(0.)), px(0.)),
        offset
            .y
            .clamp(-(content.height - viewport.height).max(px(0.)), px(0.)),
    )
}

#[cfg(all(test, feature = "gpui-test"))]
mod tests {
    use super::{scroll_region, scroll_region_unsmoothed};
    use gpui_kit::InteractiveElement;
    use gpui_kit::StatefulInteractiveElement;
    use gpui_kit::base::ScrollbarAxis;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        Context, IntoElement, ParentElement, Render, ScrollDelta, ScrollHandle, SharedString,
        Styled, Window, div, point, px,
    };
    use std::time::Duration;

    use crate::observe::TestObserve;

    /// Ten 50px rows in a 100px viewport: 400px of vertical overflow.
    struct SpikeView {
        handle: ScrollHandle,
        rows: usize,
    }

    impl Render for SpikeView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            // 10 px test-fixture inset: keeps the scroll area off the test
            // window's edges; not a production surface metric.
            div().size_full().p(px(10.)).child(
                // The load-bearing structure under test: the scroll area
                // and the bar overlay are siblings under one relative
                // wrapper.
                scroll_region(
                    "scrollbar-spike-area",
                    &self.handle,
                    ScrollbarAxis::Vertical,
                    div()
                        .id("spike-area")
                        .gpui_test_observe()
                        .w_full()
                        .h_full()
                        .flex()
                        .flex_col()
                        .overflow_y_scroll()
                        .track_scroll(&self.handle)
                        .restrict_scroll_to_axis()
                        .children((0..self.rows).map(|ix| {
                            div()
                                .id(SharedString::from(format!("spike-row-{ix}")))
                                .gpui_test_observe()
                                .flex_none()
                                .w_full()
                                .h(px(50.))
                        })),
                )
                .w(px(100.))
                .h(px(100.)),
            )
        }
    }

    #[gpui_kit::test]
    fn bar_overlay_stays_pinned_while_content_scrolls(cx: &mut gpui_kit::TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| SpikeView {
            handle: ScrollHandle::new(),
            rows: 10,
        });
        cx.update(|window, cx| {
            window.render_frame(cx);
            let area = window.find("spike-area").bounds();
            assert_eq!(
                window.find("scrollbar-spike-area").bounds(),
                area,
                "the overlay must pin to the container exactly"
            );

            // Wheel down 300px of the 400px overflow: the content moves, the
            // overlay does not.
            window.scroll(
                "spike-area",
                ScrollDelta::Pixels(point(px(0.), px(-300.))),
                cx,
            );
            window.render_frame(cx);
            // During development an observed overlay could lose its frame
            // registration across a scroll; wait a few frames for the
            // observation before measuring so the test reports drift, not a
            // registration gap.
            for _ in 0..4 {
                if window.try_find("scrollbar-spike-area").is_some() {
                    break;
                }
                window.render_frame(cx);
            }
            let area = window.find("spike-area").bounds();
            let last = window.find("spike-row-9").bounds();
            assert_eq!(last.top(), area.top() + px(450. - 300.));
            assert_eq!(window.find("scrollbar-spike-area").bounds(), area);

            // Overscroll: the container clamps at its prepaint, so the last
            // row's bottom lands on the container's bottom edge. Render-side
            // offset readers must clamp the same way (`clamped_offset`).
            window.scroll(
                "spike-area",
                ScrollDelta::Pixels(point(px(0.), px(-700.))),
                cx,
            );
            window.render_frame(cx);
            let area = window.find("spike-area").bounds();
            let last = window.find("spike-row-9").bounds();
            assert_eq!(last.bottom(), area.bottom());
            assert_eq!(window.find("scrollbar-spike-area").bounds(), area);
        });
    }

    #[gpui_kit::test]
    fn bar_overlay_leaves_short_content_untouched(cx: &mut gpui_kit::TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| SpikeView {
            handle: ScrollHandle::new(),
            rows: 1,
        });
        cx.update(|window, cx| {
            window.render_frame(cx);
            let first = window.find("spike-row-0").bounds();
            window.scroll(
                "spike-area",
                ScrollDelta::Pixels(point(px(0.), px(-300.))),
                cx,
            );
            window.render_frame(cx);
            assert_eq!(window.find("spike-row-0").bounds(), first);
        });
    }

    struct UnsmoothedSpikeView {
        handle: ScrollHandle,
    }

    impl Render for UnsmoothedSpikeView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().p(px(10.)).child(
                scroll_region_unsmoothed(
                    "scrollbar-unsmoothed-area",
                    &self.handle,
                    ScrollbarAxis::Vertical,
                    div()
                        .id("unsmoothed-area")
                        .gpui_test_observe()
                        .w_full()
                        .h_full()
                        .overflow_y_scroll()
                        .track_scroll(&self.handle)
                        .child(div().w_full().h(px(1000.))),
                )
                .w(px(100.))
                .h(px(100.)),
            )
        }
    }

    #[gpui_kit::test]
    fn scroll_region_animates_discrete_wheel_steps(cx: &mut gpui_kit::TestAppContext) {
        let handle = ScrollHandle::new();
        let (_, cx) = cx.add_window_view({
            let handle = handle.clone();
            move |_, _| SpikeView { handle, rows: 10 }
        });
        let line_height = cx.update(|window, _| window.line_height());
        cx.update(|window, cx| window.render_frame(cx));

        cx.update(|window, cx| {
            window.scroll("spike-area", ScrollDelta::Lines(point(0., -2.)), cx);
        });
        assert_eq!(
            handle.offset().y,
            px(0.),
            "scroll_region must undo the native wheel jump"
        );

        for _ in 0..32 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.update(|window, cx| {
                window.simulate_next_frame(cx);
            });
        }
        assert_eq!(handle.offset().y, -2. * line_height);
    }

    #[gpui_kit::test]
    fn scroll_region_unsmoothed_keeps_wheel_steps_immediate(cx: &mut gpui_kit::TestAppContext) {
        let handle = ScrollHandle::new();
        let (_, cx) = cx.add_window_view({
            let handle = handle.clone();
            move |_, _| UnsmoothedSpikeView { handle }
        });
        let line_height = cx.update(|window, _| window.line_height());
        cx.update(|window, cx| window.render_frame(cx));

        cx.update(|window, cx| {
            window.scroll("unsmoothed-area", ScrollDelta::Lines(point(0., -2.)), cx);
        });
        assert_eq!(handle.offset().y, -2. * line_height);
    }
}
