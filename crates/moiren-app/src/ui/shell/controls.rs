//! Small, shared workstation building blocks. Actions always use ActionButton.
use moiren_i18n::t;

use super::*;
pub(crate) use crate::ui::inspector::InspectorSection;
use crate::ui::widgets::layout::SectionTitle;
// The kit's pure-visual layout primitives, forwarded so every shell and
// page module that already spreads `controls::*` reaches them by name.
pub(crate) use crate::ui::widgets::layout::{
    ButtonGroupFrame, PopoverSurface, PropertyRow, status_item_skin,
};

/// A secondary label in the `Label` role: Inter 12 / 16, regular.
pub(crate) fn label(text: impl Into<SharedString>) -> Div {
    div()
        .text_role(theme::TextRole::Label)
        .text_color(theme::fg::SECONDARY)
        .child(text.into())
}

/// A page or object title in the `Heading` role: Inter 15 / 20, bold.
pub(crate) fn heading(text: impl Into<SharedString>) -> Div {
    div().text_role(theme::TextRole::Heading).child(text.into())
}

/// Computes the opaque badge pill fill by compositing `theme::soft(color)`
/// over [`theme::surface::PANEL`]. Keeping the pill opaque guarantees the same
/// WCAG AA contrast (≥4.5:1) when a badge sits on a hovered `surface::RAISED`
/// row or `surface::HOVER` control instead of washing out to 4.26:1.
fn badge_bg(color: Hsla) -> Hsla {
    let fg = color.to_rgb();
    let bg = theme::surface::PANEL.to_rgb();
    let a = theme::alpha::SOFT;
    gpui_kit::Rgba {
        r: fg.r * a + bg.r * (1. - a),
        g: fg.g * a + bg.g * (1. - a),
        b: fg.b * a + bg.b * (1. - a),
        a: 1.,
    }
    .into()
}

/// A small status pill in the `LabelStrong` role over an opaque soft tint of
/// its color so hover surfaces never degrade its text contrast.
pub(crate) fn badge(text: impl Into<SharedString>, color: Hsla) -> Div {
    div()
        .flex_none()
        .px(px(theme::SPACE_1_5))
        // 3 px: badge's vertical inset around the label's line box, tighter
        // than the spacing grid's steps.
        .py(px(3.))
        .rounded(px(theme::RADIUS_SM))
        .bg(badge_bg(color))
        .text_color(color)
        .text_role(theme::TextRole::LabelStrong)
        .child(text.into())
}

/// A read-only property row: the kit's fixed 88 px label column and the
/// value column after it, so every value in a group starts at the same x.
/// The wrapper stays a `Div` because call sites chain ids and accessible
/// labels onto the row.
pub(crate) fn detail(key: &str, value: impl Into<SharedString>) -> Div {
    div()
        .w_full()
        .child(PropertyRow::new(key.to_owned(), value))
}

/// A [`detail`] row whose value renders in the mono readout face: stream
/// parameters and clock counters are numbers that update live, and the mono
/// face keeps the digits from drifting sideways as they change.
pub(crate) fn detail_mono(key: &str, value: impl Into<SharedString>) -> Div {
    div()
        .w_full()
        .child(PropertyRow::new(key.to_owned(), value).mono())
}

/// A label-less mono readout cell: the property row's value voice without its
/// 88 px label column. For the matrix cell and the stepper readout between
/// two buttons, where a `detail("", …)` would spend the column on nothing.
pub(crate) fn mono_readout(value: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .text_role(theme::TextRole::MetricSm)
        .text_color(theme::fg::PRIMARY)
        .child(value.into())
}

/// Consistent identity and group hierarchy for the right-hand console. The
/// 2 px accent bar plus the 6 px inset is 8: on the panel's 16 px rail the
/// title lands on the 24 px content line, so the inspector has two left
/// rails (16 / 24) and not a third at 30.
pub(crate) fn inspector_identity(
    kicker: impl Into<SharedString>,
    accent: Hsla,
    title: impl IntoElement,
) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_none()
        .gap(px(theme::SPACE_1))
        .border_l_2()
        .border_color(accent)
        .pl(px(theme::SPACE_1_5))
        .child(
            div()
                .text_role(theme::TextRole::LabelStrong)
                .text_color(accent)
                .child(kicker.into()),
        )
        .child(title)
}

pub(crate) fn inspector_sections() -> Div {
    // The accordion's rules span the panel, while its contents keep their inset.
    div().flex().flex_col().flex_none().mx(px(-theme::RAIL_PAD))
}

pub(crate) fn inspector_section<E: IntoElement>(
    shell: &StudioShell,
    cx: &Context<StudioShell>,
    section: InspectorSection,
    title: impl Into<SharedString>,
    summary: Option<SharedString>,
    content: impl FnOnce() -> E,
) -> Div {
    let open = shell.inspector.read(cx).section_open(section);
    let title = title.into();
    let this = cx.entity();
    let mut header = SectionTitle::rail(title.clone())
        .icon(section.icon())
        .disclosure(open)
        .fill();
    if !open {
        header = header.muted();
    }
    if let Some(text) = summary {
        header = header.summary(text);
    }
    div()
        .flex()
        .flex_col()
        .flex_none()
        .child(hairline())
        .child(
            base::Button::new(section.trigger_id())
                .track_focus(shell.inspector.read(cx).section_focus(section))
                .aria_expanded(open)
                .accessibility_label(title)
                .w_full()
                .justify_between()
                .gap(px(theme::SPACE_2))
                .px(px(theme::RAIL_CONTENT))
                .py(px(theme::SPACE_2))
                .min_h(px(ControlSize::Small.metrics().height))
                .text_role(theme::TextRole::LabelStrong)
                .text_color(if open {
                    theme::fg::PRIMARY
                } else {
                    theme::fg::SECONDARY
                })
                .cursor_pointer()
                .hover(|s| s.bg(theme::surface::RAISED).text_color(theme::fg::PRIMARY))
                .focus_visible(|s| {
                    s.bg(theme::surface::RAISED)
                        .text_color(theme::border::FOCUS)
                })
                .child(header)
                .on_click(move |_, _, cx| {
                    this.update(cx, |shell, cx| {
                        shell
                            .inspector
                            .update(cx, |inspector, _| inspector.toggle_section(section));
                        cx.notify();
                    });
                }),
        )
        .when(open, |section| {
            section.child(
                div()
                    .px(px(theme::SPACE_4 + theme::SPACE_2))
                    .pt(px(theme::SPACE_1))
                    .pb(px(theme::SPACE_3))
                    .child(content()),
            )
        })
}

pub(crate) fn inspector_section_body() -> Div {
    div().flex().flex_col().gap(px(theme::SPACE_2))
}

pub(crate) fn inspector_caption(text: impl Into<SharedString>) -> Div {
    div()
        .text_role(theme::TextRole::LabelStrong)
        .text_color(theme::fg::SECONDARY)
        .child(text.into())
}

/// A 1px horizontal rule separating an inspector panel's sections.
pub(crate) fn hairline() -> Div {
    div()
        .w_full()
        .flex_none()
        .h(px(theme::HAIRLINE_W))
        .bg(theme::border::HAIRLINE)
}

/// The shared empty-state geometry (design 24 §4): the icon tile's edge and
/// the glyph inside it. One source for the helper and the graph inspector's
/// empty selection, which is the same block.
pub(crate) const EMPTY_TILE: f32 = 64.;
pub(crate) const EMPTY_ICON: f32 = 28.;

/// A composed empty state: an icon tile over an optional title and one
/// sentence, centered in whatever box the caller gives it. The graph
/// inspector's empty selection established the pattern; every panel's empty
/// state (nodes, routes, devices) shares it here. `flex_1` fills the
/// caller's remaining height, so give the helper a sized parent (a scroll
/// container's content box does when the content is shorter than the
/// viewport). The block is observed under `id` and its tile under
/// `{id}-art`, so a test can address the illustration of any empty state.
pub(crate) fn empty_state(
    id: &'static str,
    icon: &'static str,
    title: Option<SharedString>,
    hint: impl Into<SharedString>,
) -> impl IntoElement {
    let art = SharedString::from(format!("{id}-art"));
    div()
        .id(id)
        .flex()
        .flex_1()
        .min_h_0()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(theme::SPACE_2))
        .px(px(theme::SPACE_4))
        .child(
            div()
                .id(art)
                .flex()
                .flex_none()
                .w(px(EMPTY_TILE))
                .h(px(EMPTY_TILE))
                .items_center()
                .justify_center()
                .rounded(px(theme::RADIUS_LG))
                .bg(theme::surface::RAISED)
                .child(
                    component::Icon::default()
                        .path(icon)
                        .size(px(EMPTY_ICON))
                        .text_color(theme::fg::MUTED),
                )
                .gpui_test_observe(),
        )
        .children(title.map(|title| {
            div()
                .text_role(theme::TextRole::Heading)
                .text_center()
                .child(title)
        }))
        .child(label(hint).text_center())
        .gpui_test_observe()
}

/// The click-to-type editor chrome: a transparent, borderless
/// [`component::input::Input`] with a single 1px underline drawn along the
/// bottom of its wrapper. The component's own chrome — filled background,
/// full border, corner radius, 10px/8px padding, fixed 32px height,
/// 0.875rem text at a fixed 1.25rem line height — is stripped so the text
/// sits exactly where the readout it replaced sat: the caller's font
/// cascades in, the size and line box (`phi` × font size, gpui's text
/// default) match the label, padding is zero, and the field spans the
/// wrapper's width with the requested alignment. The wrapper stops mouse
/// presses from propagating so a click inside the editor never reaches the
/// window root's outside-click commit. The editor box is observed under
/// `editable-editor` (keyed by the input state) so tests can assert the
/// no-jump geometry.
pub(crate) fn underline_editor(
    input: &Entity<component::input::InputState>,
    text_size: Pixels,
    align: TextAlign,
    refused: Option<&str>,
) -> impl IntoElement {
    div()
        .id(("editable-editor", input.entity_id()))
        .relative()
        .w_full()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        // Single-line `InputState::enter` calls `cx.propagate()` after
        // queuing `InputEvent::PressEnter` (for dialogs/chat submit). Without
        // an ancestor consuming `Enter`, GPUI treats the keystroke as
        // unhandled and falls through to `replace_text_in_range("\n")`,
        // which normalizes to `""` and wipes an all-selected prefill before
        // `PressEnter` fires. Consume `Enter` here after `InputState` emits.
        .on_action(|_: &component::input::Enter, _, _| {})
        .child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .h(px(theme::HAIRLINE_W))
                // A refused entry paints the danger underline instead of
                // the resting hairline; its hint rides as the tooltip, so
                // the compact strip boxes (17–24 px) need no extra row.
                .bg(if refused.is_some() {
                    theme::status::DANGER
                } else {
                    theme::border::DEFAULT
                }),
        )
        .child(
            component::input::Input::new(input)
                .appearance(false)
                // Explicit zero padding: the Input's own chrome is stripped
                // so the editor sits exactly where the readout it replaced
                // sat (see the doc comment above).
                .px(px(0.))
                .py(px(0.))
                .h_auto()
                .text_size(text_size)
                .line_height(phi())
                .when(align == TextAlign::Center, |input| input.text_center())
                .when(align == TextAlign::Right, |input| input.text_right()),
        )
        .when_some(refused, |editor, hint| {
            let hint = SharedString::from(hint.to_owned());
            editor.tooltip(move |window, cx| {
                component::tooltip::Tooltip::new(hint.clone()).build(window, cx)
            })
        })
        .gpui_test_observe()
}

/// How a click-to-type readout shows its inline editor: closed (the plain
/// value), open for typing, or open on text that was refused — kept on the
/// user's text with the danger underline and the accepted range as its
/// hint (see `editors::EntryOutcome::Refused`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum EditState<'a> {
    Closed,
    Open,
    Refused(&'a str),
}

impl<'a> EditState<'a> {
    /// The state for an editor of the family that owns `editing`: closed
    /// when it names another id, otherwise open — refused, with `hint`,
    /// when the family carries a refusal.
    pub(crate) fn of(editing: bool, hint: Option<&'a str>) -> Self {
        match (editing, hint) {
            (false, _) => Self::Closed,
            (true, None) => Self::Open,
            (true, Some(hint)) => Self::Refused(hint),
        }
    }
}

/// Click-to-type numeric readout shared by the mixer strip, the balance
/// label and the inspector rows: a plain text value until clicked, then an
/// underline-only inline editor (`underline_editor`) in the same box.
/// `text_size` and `align` style the label and the editor alike so the text
/// neither moves nor resizes when the editor opens. The helper owns no
/// parsing — the call site's `on_start` enters edit mode and the value
/// family's input subscription commits on Enter/blur; a refused editor
/// stays open in the danger state until it parses or Escape restores the
/// original. The site keeps its layout styling and `gpui_test_observe` by
/// chaining on the returned `Stateful<Div>`.
pub(crate) fn editable_value(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    state: EditState,
    input: &Entity<component::input::InputState>,
    on_start: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    text_size: Pixels,
    align: TextAlign,
) -> Stateful<Div> {
    if let EditState::Open | EditState::Refused(_) = state {
        let refused = match state {
            EditState::Refused(hint) => Some(hint),
            EditState::Open | EditState::Closed => None,
        };
        return div()
            .id(id)
            .child(underline_editor(input, text_size, align, refused));
    }
    div()
        .id(id)
        .cursor_pointer()
        .text_size(text_size)
        .when(align == TextAlign::Center, |label| label.text_center())
        .when(align == TextAlign::Right, |label| label.text_right())
        .child(text.into())
        .tooltip(|window, cx| {
            component::tooltip::Tooltip::new(t!("Click to type a value").into_owned())
                .build(window, cx)
        })
        .on_click(on_start)
}

/// The refused entry's hint as a caption line, for the sites with room
/// under the editor (the inspector rows); the compact strip boxes carry the
/// same text as the editor's tooltip instead.
pub(crate) fn entry_hint_line(hint: &str) -> Div {
    div()
        .w_full()
        .min_w_0()
        .text_role(theme::TextRole::Label)
        .text_color(theme::status::DANGER)
        .child(hint.to_owned())
}

/// The inspector panel's scroll container. The outer column sizing lives on
/// [`panel_host`] so the bar overlay can pin there as the panel's sibling
/// (a scroll container translates its children by the offset at prepaint,
/// so an overlay inside it would drift away with the content). The panel
/// renders inside the cached inspector splice: its offset rides the
/// `InspectorKey`, since a cached panel replays baked paint coordinates
/// until its key changes. The one bar over it is `InspectorView`'s own,
/// mounted outside the cache splice.
pub(crate) fn panel(id: &'static str, scroll: &ScrollHandle) -> Stateful<Div> {
    div()
        .id(id)
        .w_full()
        .h_full()
        .flex()
        .flex_col()
        .p(px(theme::RAIL_PAD))
        .gap(px(theme::SPACE_3))
        .bg(theme::surface::PANEL)
        .border_l_1()
        .border_color(theme::border::DEFAULT)
        .track_scroll(scroll)
        .overflow_y_scroll()
}

/// The inspector panel's host: the fixed-width column the cached panel
/// splice fills. It is a plain column on purpose — the panel is the one
/// scroll container and `InspectorView` mounts the one overlay bar over it,
/// outside the cache; a second `scroll_region` here used to mount a second
/// bar on the same handle inside the cache, so Matrix and the empty states
/// painted two thumbs.
pub(crate) fn panel_host(panel: impl IntoElement) -> impl IntoElement {
    div()
        .flex_none()
        .w(px(theme::INSPECTOR_WIDTH))
        .h_full()
        .child(panel)
}

pub(crate) fn button(id: impl Into<ElementId>, text: impl Into<SharedString>) -> ActionButton {
    ActionButton::new(id, text).size(ControlSize::Small)
}

pub(crate) fn edit(
    this: Entity<StudioShell>,
    edit: crate::service::GraphEdit,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) {
    move |_, _, cx| {
        this.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| {
                state.dispatch(AppRequest::EditGraph(edit.clone()))
            });
            cx.notify();
        })
    }
}

/// One inspector section: a hairline rule over its muted `LabelStrong`
/// caption, then the section's rows `SPACE_1_5` apart.
pub(crate) fn inspector_group(id: &'static str, title: &str) -> Div {
    div()
        .flex()
        .flex_col()
        .pt(px(theme::SPACE_1))
        .gap(px(theme::SPACE_1_5))
        .child(hairline())
        .child(
            div()
                .id(id)
                .gpui_test_observe()
                .text_role(theme::TextRole::LabelStrong)
                .text_color(theme::fg::MUTED)
                .child(title.to_owned()),
        )
}

pub(crate) fn stereo_controls(
    node: &crate::service::GraphNodeState,
    cx: &Context<StudioShell>,
) -> Div {
    use crate::service::GraphEdit;
    div().w_full().child(
        ButtonGroupFrame::new().child(
            div()
                .flex()
                .w_full()
                .h(px(ControlSize::Small.metrics().height))
                .child(
                    div().flex_1().min_w_0().child(
                        button("mix-mono", t!("Mono"))
                            .group_cell()
                            .choice(node.mono)
                            .on_click(edit(
                                cx.entity(),
                                GraphEdit::SetMono {
                                    node: node.id,
                                    mono: !node.mono,
                                },
                            )),
                    ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .border_l_1()
                        .border_color(theme::border::DEFAULT)
                        .child(
                            button("mix-swap", t!("Swap"))
                                .group_cell()
                                .choice(node.swap)
                                .on_click(edit(
                                    cx.entity(),
                                    GraphEdit::SetSwap {
                                        node: node.id,
                                        swap: !node.swap,
                                    },
                                )),
                        ),
                ),
        ),
    )
}

#[cfg(all(test, feature = "gpui-test"))]
mod tests {
    use super::{heading, inspector_caption, label, theme};
    use gpui_kit::prelude::*;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, IntoElement, Render, Window, div, px};
    use moiren_ui_kit::observe::TestObserve;

    struct TextProbes;

    impl Render for TextProbes {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .flex()
                .flex_col()
                .items_start()
                .child(
                    div()
                        .id("probe-label")
                        .gpui_test_observe()
                        .child(label("Label")),
                )
                .child(
                    div()
                        .id("probe-heading")
                        .gpui_test_observe()
                        .child(heading("Heading")),
                )
                .child(
                    div()
                        .id("probe-caption")
                        .gpui_test_observe()
                        .child(inspector_caption("Caption")),
                )
        }
    }

    #[test]
    fn badge_bg_keeps_aa_contrast_on_resting_and_hovered_rows() {
        use super::badge_bg;

        fn luminance(color: gpui_kit::Hsla) -> f32 {
            let rgb = color.to_rgb();
            let lin = |c: f32| {
                if c <= 0.03928 {
                    c / 12.92
                } else {
                    ((c + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * lin(rgb.r) + 0.7152 * lin(rgb.g) + 0.0722 * lin(rgb.b)
        }
        fn contrast(fg: gpui_kit::Hsla, bg: gpui_kit::Hsla) -> f32 {
            let (l1, l2) = (luminance(fg), luminance(bg));
            (l1.max(l2) + 0.05) / (l1.min(l2) + 0.05)
        }
        fn composite(fg: gpui_kit::Hsla, bg: gpui_kit::Hsla) -> gpui_kit::Hsla {
            let f = fg.to_rgb();
            let b = bg.to_rgb();
            gpui_kit::Rgba {
                r: f.r * fg.a + b.r * (1. - fg.a),
                g: f.g * fg.a + b.g * (1. - fg.a),
                b: f.b * fg.a + b.b * (1. - fg.a),
                a: 1.,
            }
            .into()
        }

        for (name, color) in [
            ("fg::PRIMARY", theme::fg::PRIMARY),
            ("fg::SECONDARY", theme::fg::SECONDARY),
            ("fg::MUTED", theme::fg::MUTED),
            ("status::SUCCESS", theme::status::SUCCESS),
            ("status::INFO", theme::status::INFO),
            ("status::WARNING", theme::status::WARNING),
            ("status::DANGER", theme::status::DANGER),
            ("border::FOCUS", theme::border::FOCUS),
            ("signal::ACTIVE", theme::signal::ACTIVE),
            ("state::PENDING", theme::state::PENDING),
        ] {
            let fill = badge_bg(color);
            assert!(
                (fill.a - 1.).abs() < f32::EPSILON,
                "{name} badge fill must be opaque"
            );
            for (surface_name, surface) in [
                ("PANEL", theme::surface::PANEL),
                ("RAISED", theme::surface::RAISED),
                ("HOVER", theme::surface::HOVER),
            ] {
                let effective = composite(fill, surface);
                let ratio = contrast(color, effective);
                assert!(
                    ratio >= 4.5,
                    "{name} badge contrast on {surface_name} = {ratio:.2}:1 (< 4.5:1)"
                );
            }
        }
    }

    #[gpui_kit::test]
    fn shared_text_helpers_use_the_design_line_boxes(cx: &mut gpui_kit::TestAppContext) {
        cx.update(gpui_kit::init);
        let (_, cx) = cx.add_window_view(|_, _| TextProbes);
        cx.update(|window, cx| {
            window.render_frame(cx);
            // The helpers apply their text roles whole, so each probe's box
            // is its role's line box.
            for (id, role) in [
                ("probe-label", theme::TextRole::Label),
                ("probe-heading", theme::TextRole::Heading),
                ("probe-caption", theme::TextRole::LabelStrong),
            ] {
                assert_eq!(
                    window.find(id).bounds().size.height,
                    px(theme::typography::style(role).line_height),
                    "{id} must use its role's line box"
                );
            }
        });
    }
}
