//! The layout primitives resolve to the geometry the audit fixed: measured
//! through observed wrapper probes, since the primitives themselves carry no
//! id and register nothing (that is the point of them).

use super::*;
use gpui_kit::test::{TestSupportExt, TestWindowExt};
use gpui_kit::{Context, Render, Window, size};

/// A probe wrapping one primitive. The probe is what the test observes: its
/// bounds hug the primitive's root, so the primitive's padding, width and
/// height read off the probe.
fn probe(id: &'static str, inner: impl IntoElement) -> impl IntoElement {
    div().id(id).test_support().child(inner)
}

/// A probe of a fixed width, for the primitives that size against their
/// parent (the reading column, the property row's value column).
fn sized(id: &'static str, width: f32, inner: impl IntoElement) -> impl IntoElement {
    div().id(id).w(px(width)).test_support().child(inner)
}

struct Probes;

impl Render for Probes {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let block = || div().flex_none().w(px(10.)).h(px(10.));
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_start()
            .child(sized(
                "column-wide",
                1200.,
                ReadingColumn::new().child(
                    div()
                        .id("column-wide-inner")
                        .w_full()
                        .h(px(10.))
                        .test_support(),
                ),
            ))
            .child(sized(
                "column-narrow",
                500.,
                ReadingColumn::new().child(
                    div()
                        .id("column-narrow-inner")
                        .w_full()
                        .h(px(10.))
                        .test_support(),
                ),
            ))
            .child(sized("card-stack", 300., CardShell::stack().child(block())))
            .child(sized("card-group", 300., CardShell::group().child(block())))
            .child(probe("title-group", SectionTitle::group("Group")))
            .child(probe(
                "title-rail",
                SectionTitle::rail("Rail")
                    .summary("3 items")
                    .disclosure(true),
            ))
            .child(probe("title-caption", SectionTitle::caption("Caption")))
            .child(probe("row-short", PropertyRow::new("Key", "V")))
            .child(probe(
                "row-mono",
                PropertyRow::new("Key", "-12.3 dBFS").mono(),
            ))
            .child(sized(
                "row-wrapped",
                120.,
                PropertyRow::new("Key", "a long value that must wrap inside the column"),
            ))
            .child(probe(
                "popover-panel",
                PopoverSurface::panel("surface-panel")
                    .width(280.)
                    .child(block()),
            ))
            .child(probe(
                "popover-menu",
                PopoverSurface::menu("surface-menu").child(block()),
            ))
            .child(probe(
                "popover-scrolled",
                PopoverSurface::panel("surface-panel")
                    .max_height(40.)
                    .scroll_y()
                    .child(div().flex_none().w(px(10.)).h(px(100.))),
            ))
            .child(probe(
                "popover-clipped",
                PopoverSurface::menu("surface-menu")
                    .max_height(30.)
                    .child(div().flex_none().w(px(10.)).h(px(100.))),
            ))
            .child(probe("rail", Rail::new().child(block())))
            .child(probe(
                "status-item",
                status_item_skin(div().id("status-item-inner"), false, None).child(block()),
            ))
    }
}

#[gpui_kit::test]
fn reading_column_holds_the_measure_and_narrows_with_its_parent(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let (_, cx) = cx.add_window_view(|_, _| Probes);
    cx.update(|window, cx| {
        window.resize(size(px(1200.), px(900.)));
        window.render_frame(cx);
        window.render_frame(cx);
        let wide = window.find("column-wide-inner").bounds();
        assert_eq!(wide.size.width, px(theme::READING_COLUMN));
        // Centered on the page, not left-aligned.
        assert_eq!(wide.origin.x, px((1200. - theme::READING_COLUMN) / 2.));
        let narrow = window.find("column-narrow-inner").bounds();
        assert_eq!(
            narrow.size.width,
            px(500.),
            "the column narrows with its parent"
        );
        assert_eq!(narrow.origin.x, px(0.), "no sideways scroll or overflow");
    });
}

#[gpui_kit::test]
fn card_shell_pads_stack_and_group(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let (_, cx) = cx.add_window_view(|_, _| Probes);
    cx.update(|window, cx| {
        window.resize(size(px(1200.), px(900.)));
        window.render_frame(cx);
        window.render_frame(cx);
        // The card's 1 px edge adds to the box on both axes.
        let edge = 2. * theme::stroke::HAIRLINE_W;
        let stack = window.find("card-stack").bounds();
        assert_eq!(stack.size.height, px(10. + 2. * theme::SPACE_4 + edge));
        let group = window.find("card-group").bounds();
        assert_eq!(
            group.size.height,
            px(10. + theme::SPACE_3 + theme::SPACE_1 + edge)
        );
        // Both roles span their parent and share that edge.
        assert_eq!(stack.size.width, px(300.));
        assert_eq!(group.size.width, px(300.));
    });
}

#[gpui_kit::test]
fn section_title_levels_use_their_line_boxes(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let (_, cx) = cx.add_window_view(|_, _| Probes);
    cx.update(|window, cx| {
        window.resize(size(px(1200.), px(900.)));
        window.render_frame(cx);
        window.render_frame(cx);
        let style = theme::typography::style;
        assert_eq!(
            window.find("title-group").bounds().size.height,
            px(style(TextRole::Body).line_height)
        );
        let rail = window.find("title-rail").bounds();
        assert_eq!(
            rail.size.height,
            px(style(TextRole::LabelStrong).line_height)
        );
        // The summary and the chevron ride the same line; neither grows it.
        assert!(rail.size.width > px(60.));
        assert_eq!(
            window.find("title-caption").bounds().size.height,
            px(style(TextRole::LabelStrong).line_height)
        );
    });
}

#[gpui_kit::test]
fn property_row_keeps_one_minimum_and_grows_for_a_wrapped_value(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let (_, cx) = cx.add_window_view(|_, _| Probes);
    cx.update(|window, cx| {
        window.resize(size(px(1200.), px(900.)));
        window.render_frame(cx);
        window.render_frame(cx);
        for id in ["row-short", "row-mono"] {
            assert_eq!(
                window.find(id).bounds().size.height,
                px(theme::PROPERTY_ROW_MIN_HEIGHT),
                "{id}: both value voices share the 28 px minimum"
            );
        }
        // 120 px parent: 88 label + 12 gap leaves a 20 px value column, so
        // the sentence wraps and the row grows past its minimum.
        assert!(
            window.find("row-wrapped").bounds().size.height > px(theme::PROPERTY_ROW_MIN_HEIGHT),
            "a wrapped value grows its row instead of truncating"
        );
    });
}

#[gpui_kit::test]
fn popover_surface_pads_widths_bounds_and_clips(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let (_, cx) = cx.add_window_view(|_, _| Probes);
    cx.update(|window, cx| {
        window.resize(size(px(1200.), px(900.)));
        window.render_frame(cx);
        window.render_frame(cx);
        // The face's 1 px edge adds to the box on both axes.
        let edge = 2. * theme::stroke::HAIRLINE_W;
        let panel = window.find("popover-panel").bounds();
        assert_eq!(
            panel.size.height,
            px(10. + 2. * theme::SPACE_3 + edge),
            "panel: p12"
        );
        assert_eq!(panel.size.width, px(280.), "width passes through");
        let menu = window.find("popover-menu").bounds();
        assert_eq!(
            menu.size.height,
            px(10. + 2. * theme::SPACE_1 + edge),
            "menu: p4"
        );
        assert_eq!(
            window.find("popover-scrolled").bounds().size.height,
            px(40.),
            "max_height bounds a natively scrolling face"
        );
        assert_eq!(
            window.find("popover-clipped").bounds().size.height,
            px(30.),
            "max_height bounds a clipped face"
        );
    });
}

#[gpui_kit::test]
fn rail_insets_the_panel_step_and_the_status_item_keeps_its_target(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(gpui_kit::init);
    let (_, cx) = cx.add_window_view(|_, _| Probes);
    cx.update(|window, cx| {
        window.resize(size(px(1200.), px(900.)));
        window.render_frame(cx);
        window.render_frame(cx);
        assert_eq!(
            window.find("rail").bounds().size.width,
            px(10. + 2. * theme::RAIL_PAD),
            "the rail is the 16 px step"
        );
        let item = window.find("status-item").bounds();
        assert_eq!(item.size.height, px(theme::STATUS_ITEM_HEIGHT));
        assert_eq!(
            item.size.width,
            px(10. + 2. * theme::SPACE_2),
            "px8 around the content"
        );
    });
}

/// The primitives are plain data and the skin hands the caller's element
/// back: the skinned element still takes the event handlers its state
/// machine needs, which is exactly what a wrapper could not offer.
#[test]
fn primitives_are_plain_data_and_the_skin_returns_the_callers_element() {
    let el: Stateful<Div> = div().id("kept");
    let skinned = status_item_skin(el, true, Some(theme::status::DANGER));
    // Still the caller's stateful element.
    let _bound = skinned.on_click(|_, _, _| {});
    let _ = (
        Rail::new().gap(px(0.)),
        ReadingColumn::new().max_width(320.),
        CardShell::stack().id("card"),
        CardShell::group().gap(px(4.)).pb(px(2.)),
        SectionTitle::rail("t")
            .icon(ActionIcon::Settings)
            .fill()
            .muted(),
        PropertyRow::new("k", "v").mono().label_width(64.),
        PopoverSurface::panel("surface-panel").clip(),
        PopoverSurface::menu("surface-menu").pad(0.).scroll_y(),
    );
}
