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
            .child(probe("fault-badge", FaultBadge::new()))
            .child(probe("routing-tag", RoutingTag::new("SC")))
            .child(probe(
                "routing-tag-selected",
                RoutingTag::new("SC").tone(theme::chip::SELECTED),
            ))
            .child(sized(
                "notice-block",
                300.,
                NoticeBlock::danger()
                    .title("Recording failed")
                    .body("The device stopped responding")
                    .child(block()),
            ))
            .child(probe(
                "notice-warning",
                NoticeBlock::warning().title("Heads up"),
            ))
            .child(probe(
                "notice-custom",
                NoticeBlock::info()
                    .colors(theme::chip::ACCENT.bg, theme::chip::ACCENT.fg)
                    .body("Custom"),
            ))
            .child(sized(
                "button-group-frame",
                240.,
                ButtonGroupFrame::new()
                    .child(div().id("group-cell-a").h(px(20.)).w_full().test_support())
                    .child(div().id("group-cell-b").h(px(20.)).w_full().test_support()),
            ))
            .child(sized(
                "title-rail-filled",
                260.,
                SectionTitle::rail("Rail")
                    .summary("3 items")
                    .disclosure(true)
                    .fill(),
            ))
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
fn filled_section_title_spans_its_row_and_the_status_item_keeps_its_target(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(gpui_kit::init);
    let (_, cx) = cx.add_window_view(|_, _| Probes);
    cx.update(|window, cx| {
        window.resize(size(px(1200.), px(900.)));
        window.render_frame(cx);
        window.render_frame(cx);
        assert_eq!(
            window.find("title-rail-filled").bounds().size.width,
            px(260.),
            "a filled section title spans its row so summary and chevron align right"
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

#[gpui_kit::test]
fn fault_badge_routing_tag_and_notice_block_pin_their_geometry(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let (_, cx) = cx.add_window_view(|_, _| Probes);
    cx.update(|window, cx| {
        window.resize(size(px(1200.), px(900.)));
        window.render_frame(cx);
        window.render_frame(cx);

        let badge = window.find("fault-badge").bounds();
        assert_eq!(badge.size.width, px(14.), "the fault disc is 14 px wide");
        assert_eq!(badge.size.height, px(14.), "the fault disc is 14 px tall");

        for id in ["routing-tag", "routing-tag-selected"] {
            let tag = window.find(id).bounds();
            assert_eq!(tag.size.height, px(14.), "{id}: one 14 px chip line");
            assert!(
                tag.size.width > px(6.),
                "{id}: px3 sits on both sides of the label"
            );
        }
        assert_eq!(
            window.find("routing-tag").bounds().size,
            window.find("routing-tag-selected").bounds().size,
            "the tone changes paint, not geometry"
        );

        let notice = window.find("notice-block").bounds();
        assert_eq!(notice.size.width, px(300.));
        assert_eq!(
            notice.size.height,
            px(66.),
            "p8 top+bottom, title 16, gap 4, body 16, gap 4, child 10"
        );
        assert_eq!(
            window.find("notice-warning").bounds().size.height,
            px(32.),
            "a title-only notice is p8 + one 16 px line"
        );
        assert_eq!(
            window.find("notice-custom").bounds().size.height,
            px(32.),
            "a body-only notice is p8 + one 16 px line"
        );
    });
}

#[gpui_kit::test]
fn button_group_frame_adds_the_one_pixel_edge_and_keeps_child_order(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(gpui_kit::init);
    let (_, cx) = cx.add_window_view(|_, _| Probes);
    cx.update(|window, cx| {
        window.resize(size(px(1200.), px(900.)));
        window.render_frame(cx);
        window.render_frame(cx);

        let frame = window.find("button-group-frame").bounds();
        assert_eq!(frame.size.width, px(240.));
        assert_eq!(
            frame.size.height,
            px(42.),
            "two 20 px cells plus the one-pixel border on both sides"
        );
        let first = window.find("group-cell-a").bounds();
        let second = window.find("group-cell-b").bounds();
        assert_eq!(first.size.height, px(20.));
        assert_eq!(
            second.origin.y,
            first.origin.y + px(20.),
            "children keep their given order"
        );
    });
}

#[test]
fn notice_tones_resolve_their_documented_fill_ink_pairs() {
    assert_eq!(
        NoticeTone::Warning.colors(),
        (theme::soft(theme::status::WARNING), theme::status::WARNING)
    );
    assert_eq!(
        NoticeTone::Danger.colors(),
        (theme::status::DANGER_WASH, theme::status::DANGER)
    );
    assert_eq!(
        NoticeTone::Info.colors(),
        (theme::soft(theme::status::INFO), theme::status::INFO)
    );
    assert_ne!(NoticeTone::Warning, NoticeTone::Danger);
    assert_ne!(NoticeTone::Danger, NoticeTone::Info);
}

#[test]
fn new_primitives_keep_the_house_builder_contract() {
    let _ = (
        FaultBadge::new().mt(px(2.)),
        FaultBadge::default(),
        RoutingTag::new("SC").tone(theme::chip::SELECTED).ml(px(4.)),
        RoutingTag::new("AUX").inherit_colors(),
        NoticeBlock::warning()
            .tone(NoticeTone::Danger)
            .colors(theme::surface::RAISED, theme::fg::PRIMARY)
            .title("Title")
            .body("Body")
            .child("extra")
            .children(["a", "b"])
            .gap(px(2.)),
        NoticeBlock::danger(),
        NoticeBlock::info(),
        ButtonGroupFrame::new()
            .child("cell")
            .children(["a", "b"])
            .p(px(0.)),
        ButtonGroupFrame::default(),
    );
}

/// The four primitives are pure visual slots. This guards the whole layout
/// module's live code (comments stripped at each line's `//`; the file has
/// no block comments and no `//` inside string literals) against gaining an
/// event, tooltip or focus binding.
#[test]
fn pure_visual_primitives_bind_no_events_or_focus() {
    let source = include_str!("../layout.rs");
    let code = source
        .lines()
        .map(|line| line.split("//").next().unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n");
    for forbidden in [
        ".on_click(",
        ".on_mouse_down(",
        ".on_mouse_up(",
        ".on_mouse_move(",
        ".on_any_mouse_down(",
        ".stop_propagation(",
        ".tooltip(",
        ".track_focus(",
    ] {
        assert!(
            !code.contains(forbidden),
            "layout.rs is pure visual and must not carry {forbidden}"
        );
    }
}
