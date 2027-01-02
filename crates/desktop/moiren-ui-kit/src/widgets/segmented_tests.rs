//! Real native events verify the segmented contract independently of audio hardware.

use crate::widgets::actions::ControlSize;
use crate::widgets::segmented::SegmentedControl;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{Context, IntoElement, ParentElement, Render, Styled, Window, div, px};
use std::{cell::Cell, rc::Rc};

/// Two groups in one window: the probe group routes each segment to a
/// shared counter plus the clicked index; the gated group is disabled as a
/// whole and must swallow every click.
struct Segments {
    clicks: Rc<Cell<usize>>,
    index: Rc<Cell<Option<usize>>>,
    gated: Rc<Cell<usize>>,
}

impl Render for Segments {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let mut probe = SegmentedControl::new("probe");
        for (index, title) in ["Auto", "Int", "Ext"].into_iter().enumerate() {
            let clicks = self.clicks.clone();
            let clicked = self.index.clone();
            probe = probe.segment(title, index == 1, move |_, _, _| {
                clicks.set(clicks.get() + 1);
                clicked.set(Some(index));
            });
        }
        let (first, second, third) = (self.gated.clone(), self.gated.clone(), self.gated.clone());
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(probe)
            .child(
                SegmentedControl::new("gated")
                    .disabled(true)
                    .segment("One", true, move |_, _, _| first.set(first.get() + 1))
                    .segment("Two", false, move |_, _, _| second.set(second.get() + 1))
                    .segment("Three", false, move |_, _, _| third.set(third.get() + 1)),
            )
    }
}

struct Harness<'a> {
    cx: &'a mut gpui_kit::VisualTestContext,
    clicks: Rc<Cell<usize>>,
    index: Rc<Cell<Option<usize>>>,
    gated: Rc<Cell<usize>>,
}

fn harness(cx: &mut gpui_kit::TestAppContext) -> Harness<'_> {
    cx.update(gpui_kit::init);
    let clicks = Rc::new(Cell::new(0));
    let index = Rc::new(Cell::new(None));
    let gated = Rc::new(Cell::new(0));
    let (_, cx) = cx.add_window_view(|_, _| Segments {
        clicks: clicks.clone(),
        index: index.clone(),
        gated: gated.clone(),
    });
    cx.update(|window, cx| window.render_frame(cx));
    Harness {
        cx,
        clicks,
        index,
        gated,
    }
}

/// The Primary/Ghost variant paints are not observable through the test
/// probes, so the selected fill itself is judged by the screenshot
/// comparison on the settings page; here the contract is order, ids and
/// routing.
#[gpui_kit::test]
fn segments_render_in_order_and_route_clicks_by_index(cx: &mut gpui_kit::TestAppContext) {
    let Harness {
        cx, clicks, index, ..
    } = harness(cx);
    cx.update(|window, _| {
        for (id, title) in [("probe-0", "Auto"), ("probe-1", "Int"), ("probe-2", "Ext")] {
            let segment = window.find(id);
            assert!(segment.bounds().size.width > px(0.), "{id} must paint");
            assert_eq!(segment.label(), Some(title), "{id} carries its title");
            assert_eq!(segment.checked(), Some(id == "probe-1"));
        }
    });
    for (expected, id) in [(0usize, "probe-0"), (1, "probe-1"), (2, "probe-2")] {
        let before = clicks.get();
        cx.update(|window, cx| window.click(id, cx));
        assert_eq!(clicks.get(), before + 1, "{id} must route its own click");
        assert_eq!(index.get(), Some(expected), "{id} must report its index");
    }
}

#[gpui_kit::test]
fn disabled_group_swallows_clicks(cx: &mut gpui_kit::TestAppContext) {
    let Harness { cx, gated, .. } = harness(cx);
    cx.update(|window, cx| {
        for id in ["gated-0", "gated-1", "gated-2"] {
            assert!(
                window.find(id).bounds().size.width > px(0.),
                "{id} must paint"
            );
            window.click(id, cx);
        }
    });
    assert_eq!(gated.get(), 0, "a disabled group must not route clicks");
}

struct LargeSegments {
    clicks: Rc<Cell<usize>>,
}

impl Render for LargeSegments {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let first = self.clicks.clone();
        let second = self.clicks.clone();
        div().size_full().child(
            SegmentedControl::new("large")
                .size(ControlSize::Large)
                .segment("One", true, move |_, _, _| first.set(first.get() + 1))
                .segment("Two", false, move |_, _, _| second.set(second.get() + 1)),
        )
    }
}

#[gpui_kit::test]
fn size_builder_reaches_every_segment(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let clicks = Rc::new(Cell::new(0));
    let (_, cx) = cx.add_window_view(|_, _| LargeSegments {
        clicks: clicks.clone(),
    });
    cx.update(|window, cx| {
        window.render_frame(cx);
        for id in ["large-0", "large-1"] {
            assert_eq!(
                window.find(id).bounds().size.height,
                px(ControlSize::Large.metrics().height),
                "{id} follows the segmented group's size"
            );
        }
        window.click("large-0", cx);
        window.click("large-1", cx);
    });
    assert_eq!(clicks.get(), 2, "resizing keeps each segment's handler");
}

struct ExtendedSegments {
    clicks: Rc<Cell<usize>>,
}

impl Render for ExtendedSegments {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        use crate::widgets::ActionIcon;
        use crate::widgets::segmented::Segment;
        let c1 = self.clicks.clone();
        let c2 = self.clicks.clone();
        let g1 = self.clicks.clone();
        let g2 = self.clicks.clone();
        let g3 = self.clicks.clone();
        let g4 = self.clicks.clone();
        div()
            .w(px(280.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                SegmentedControl::new("fill-quiet")
                    .fill(true)
                    .quiet(true)
                    .item(
                        Segment::new("Alpha", true, move |_, _, _| c1.set(c1.get() + 1))
                            .id("custom-alpha"),
                    )
                    .item(
                        Segment::new("Beta", false, move |_, _, _| c2.set(c2.get() + 1))
                            .id("custom-beta")
                            .icon(ActionIcon::Settings),
                    ),
            )
            .child(
                SegmentedControl::new("grid-2x2")
                    .columns(2)
                    .item(Segment::new("One", true, move |_, _, _| g1.set(g1.get() + 1)).id("g-0"))
                    .item(Segment::new("Two", false, move |_, _, _| g2.set(g2.get() + 1)).id("g-1"))
                    .item(
                        Segment::new("Three", false, move |_, _, _| g3.set(g3.get() + 1)).id("g-2"),
                    )
                    .item(
                        Segment::new("Four", false, move |_, _, _| g4.set(g4.get() + 1)).id("g-3"),
                    ),
            )
    }
}

#[gpui_kit::test]
fn extended_segments_support_custom_ids_fill_quiet_and_columns(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let clicks = Rc::new(Cell::new(0));
    let (_, cx) = cx.add_window_view(|_, _| ExtendedSegments {
        clicks: clicks.clone(),
    });
    cx.update(|window, cx| {
        window.render_frame(cx);
        let fill = window.find("fill-quiet").bounds();
        let alpha = window.find("custom-alpha").bounds();
        let beta = window.find("custom-beta").bounds();
        assert_eq!(fill.size.width, px(280.));
        assert!((alpha.size.width - beta.size.width).abs() <= px(1.));
        assert_eq!(window.find("custom-alpha").checked(), Some(true));
        assert_eq!(window.find("custom-beta").checked(), Some(false));
        window.click("custom-alpha", cx);
        window.click("custom-beta", cx);

        let g0 = window.find("g-0").bounds();
        let g1 = window.find("g-1").bounds();
        let g2 = window.find("g-2").bounds();
        let g3 = window.find("g-3").bounds();
        assert_eq!(g0.top(), g1.top());
        assert_eq!(g2.top(), g3.top());
        assert!(g2.top() > g0.top());
        assert_eq!(g0.left(), g2.left());
        assert_eq!(g1.left(), g3.left());
        window.click("g-3", cx);
    });
    assert_eq!(clicks.get(), 3);
}

struct WrappedSegments {
    clicks: Rc<Cell<usize>>,
}

impl Render for WrappedSegments {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        use crate::widgets::segmented::Segment;
        let mut control = SegmentedControl::new("wrapped")
            .size(ControlSize::Xs)
            .wrap(true);
        for index in 0..6 {
            let clicks = self.clicks.clone();
            control = control.item(
                Segment::new(format!("Item {index}"), index == 2, move |_, _, _| {
                    clicks.set(clicks.get() + 1);
                })
                .id(format!("wrap-{index}")),
            );
        }
        div().w(px(140.)).child(control)
    }
}

#[gpui_kit::test]
fn wrapped_segments_wrap_inside_well_and_route_clicks(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let clicks = Rc::new(Cell::new(0));
    let (_, cx) = cx.add_window_view(|_, _| WrappedSegments {
        clicks: clicks.clone(),
    });
    cx.update(|window, cx| {
        window.render_frame(cx);
        let group = window.find("wrapped").bounds();
        let first = window.find("wrap-0").bounds();
        let last = window.find("wrap-5").bounds();
        assert_eq!(group.size.width, px(140.));
        assert!(last.top() > first.top(), "items should wrap onto new rows");
        assert!(last.bottom() <= group.bottom());
        window.click("wrap-5", cx);
    });
    assert_eq!(clicks.get(), 1);
}
