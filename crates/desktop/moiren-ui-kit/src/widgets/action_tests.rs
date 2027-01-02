//! Real native events verify the action contract independently of audio hardware.

use super::ActionIcon;
use super::actions::{ActionButton, ControlSize, IconButton, ToggleIconButton};
use super::navigation::{WindowAction, WindowControlButton, WorkspaceTab};
use crate::theme;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{Context, IntoElement, ParentElement, Render, Styled, Window, div, px};
use std::{cell::Cell, rc::Rc};

struct Actions {
    activations: Rc<Cell<usize>>,
    request: Rc<Cell<Option<bool>>>,
    selected: bool,
}

impl Render for Actions {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let count = self.activations.clone();
        let icon_count = count.clone();
        let window_count = count.clone();
        let disabled_count = count.clone();
        let request = self.request.clone();
        let disabled_request = request.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_2))
            .child(
                ActionButton::new("action", "Apply")
                    .on_click(move |_, _, _| count.set(count.get() + 1)),
            )
            .child(
                IconButton::new("icon", "Settings", ActionIcon::Settings)
                    .tooltip("Open settings")
                    .on_click(move |_, _, _| icon_count.set(icon_count.get() + 1)),
            )
            .child(
                WindowControlButton::new("window", WindowAction::Minimize)
                    .tooltip("Minimize window")
                    .on_click(move |_, _, _| window_count.set(window_count.get() + 1)),
            )
            .child(
                ActionButton::new("disabled", "Disabled")
                    .disabled(true)
                    .on_click(move |_, _, _| disabled_count.set(disabled_count.get() + 1)),
            )
            .child(
                ToggleIconButton::new("toggle", "Monitor", ActionIcon::Settings)
                    .selected(self.selected)
                    .tooltip("Toggle monitor")
                    .on_change(move |value, _, _, _| request.set(Some(value))),
            )
            .child(
                ToggleIconButton::new("disabled-toggle", "Disabled monitor", ActionIcon::Settings)
                    .selected(true)
                    .disabled(true)
                    .on_change(move |value, _, _, _| disabled_request.set(Some(value))),
            )
            .child(ActionButton::menu_item("current", "Current", true))
            .child(ActionButton::menu_item("other", "Other", false))
            .child(ActionButton::menu_item("create", "Create", None))
            .child(
                div()
                    .flex()
                    .h(px(ControlSize::Small.metrics().height))
                    .child(ActionButton::new("quiet", "Section").quiet_choice(true))
                    .child(
                        div()
                            .flex_1()
                            .child(ActionButton::new("flat", "Mute").group_cell().choice(false)),
                    ),
            )
            .child(
                WorkspaceTab::new("selected-tab", "Graph")
                    .active(true)
                    .tooltip("Graph workspace"),
            )
            .child(WorkspaceTab::new("disabled-tab", "Devices").enabled(false))
    }
}

struct Harness<'a> {
    view: gpui_kit::Entity<Actions>,
    cx: &'a mut gpui_kit::VisualTestContext,
    count: Rc<Cell<usize>>,
    request: Rc<Cell<Option<bool>>>,
}

fn harness(cx: &mut gpui_kit::TestAppContext) -> Harness<'_> {
    cx.update(gpui_kit::init);
    let count = Rc::new(Cell::new(0));
    let request = Rc::new(Cell::new(None));
    let (view, cx) = cx.add_window_view(|_, _| Actions {
        activations: count.clone(),
        request: request.clone(),
        selected: false,
    });
    cx.update(|window, cx| window.render_frame(cx));
    Harness {
        view,
        cx,
        count,
        request,
    }
}

#[gpui_kit::test]
fn action_family_uses_pointer_enter_and_space_once(cx: &mut gpui_kit::TestAppContext) {
    let Harness { cx, count, .. } = harness(cx);
    for id in ["action", "icon", "window"] {
        let before = count.get();
        cx.update(|window, cx| {
            window.click(id, cx);
            assert_eq!(window.find(id).focused(), Some(true));
            window.press("enter", cx);
            window.press("space", cx);
        });
        assert_eq!(count.get(), before + 3, "{id} must activate once per input");
    }
    cx.update(|window, cx| window.click("disabled", cx));
    assert_eq!(count.get(), 9);
}

#[gpui_kit::test]
fn dropdowns_distinguish_choices_from_plain_actions(cx: &mut gpui_kit::TestAppContext) {
    let Harness { cx, .. } = harness(cx);
    cx.update(|window, _| {
        assert_eq!(window.find("current").checked(), Some(true));
        assert_eq!(window.find("other").checked(), Some(false));
        assert_eq!(window.find("create").checked(), None);
        assert_eq!(window.find("quiet").checked(), Some(true));
        assert_eq!(window.find("flat").checked(), Some(false));
        assert_eq!(window.find("action").checked(), None);
    });
}

#[gpui_kit::test]
fn toggle_waits_for_owner_and_disabled_toggle_is_inert(cx: &mut gpui_kit::TestAppContext) {
    let Harness {
        view, cx, request, ..
    } = harness(cx);
    cx.update(|window, cx| {
        window.click("toggle", cx);
        assert_eq!(request.get(), Some(true));
        assert_eq!(
            window.find("toggle").checked(),
            Some(false),
            "requests do not imply confirmation"
        );
        window.press("space", cx);
        assert_eq!(request.get(), Some(true));
        view.update(cx, |view, _| view.selected = true);
        window.render_frame(cx);
        assert_eq!(window.find("toggle").checked(), Some(true));
        window.press("enter", cx);
        assert_eq!(request.get(), Some(false));
        window.click("disabled-toggle", cx);
        assert_eq!(request.get(), Some(false));
        assert_eq!(window.find("toggle").focused(), Some(true));
        assert_eq!(window.find("disabled-toggle").checked(), Some(true));
    });
}

#[gpui_kit::test]
fn workspace_selection_is_exposed_and_disabled_tab_cannot_focus(cx: &mut gpui_kit::TestAppContext) {
    let Harness { cx, .. } = harness(cx);
    cx.update(|window, cx| {
        assert_eq!(window.find("selected-tab").selected(), Some(true));
        window.click("action", cx);
        window.click("disabled-tab", cx);
        assert_eq!(window.find("action").focused(), Some(true));
    });
}

struct Sizes;
impl Render for Sizes {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .children(
                [
                    ControlSize::Xs,
                    ControlSize::Small,
                    ControlSize::Medium,
                    ControlSize::Large,
                ]
                .into_iter()
                .map(|size| {
                    ActionButton::new(format!("{size:?}"), "Apply on next start").size(size)
                }),
            )
            .children(
                [
                    ControlSize::Xs,
                    ControlSize::Small,
                    ControlSize::Medium,
                    ControlSize::Large,
                ]
                .into_iter()
                .map(|size| {
                    ToggleIconButton::new(
                        format!("toggle-{size:?}"),
                        "Monitor",
                        ActionIcon::Settings,
                    )
                    .size(size)
                }),
            )
            .child(ToggleIconButton::new(
                "toggle-default",
                "Monitor",
                ActionIcon::Settings,
            ))
    }
}

#[gpui_kit::test]
fn sizes_resolve_control_heights_without_shrinking_long_labels(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let (_, cx) = cx.add_window_view(|_, _| Sizes);
    cx.update(|window, cx| {
        window.render_frame(cx);
        // The one density ladder: Xs and Small share the small height, so
        // the dense slot keeps its click target and only tightens padding.
        for (id, height) in [("Xs", 28.), ("Small", 28.), ("Medium", 32.), ("Large", 36.)] {
            let bounds = window.find(id).bounds();
            assert_eq!(bounds.size.height, px(height));
            assert!(
                bounds.size.width >= px(110.),
                "the label must retain its natural width"
            );
        }
        for (id, side) in [
            ("toggle-Xs", 28.),
            ("toggle-Small", 28.),
            ("toggle-Medium", 32.),
            ("toggle-Large", 36.),
        ] {
            let bounds = window.find(id).bounds();
            assert_eq!(bounds.size.width, px(side), "{id}: square target width");
            assert_eq!(bounds.size.height, px(side), "{id}: size ladder height");
        }
        let default = window.find("toggle-default").bounds();
        assert_eq!(default.size.width, px(32.), "default stays 32 px wide");
        assert_eq!(default.size.height, px(32.), "default stays 32 px tall");
    });
}

struct Aliases {
    clicks: Rc<Cell<usize>>,
    toggle: Rc<Cell<Option<bool>>>,
}

impl Render for Aliases {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let count = self.clicks.clone();
        let icon_count = self.clicks.clone();
        let window_count = self.clicks.clone();
        let disabled_count = self.clicks.clone();
        let toggle = self.toggle.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_2))
            .child(ActionButton::new("alias-selected", "Selected").selected(true))
            .child(ActionButton::new("alias-unselected", "Unselected").selected(false))
            .child(
                ActionButton::new("alias-click", "Apply")
                    .selected(true)
                    .on_click(move |_, _, _| count.set(count.get() + 1)),
            )
            .child(
                IconButton::new("alias-icon", "Settings", ActionIcon::Settings)
                    .tooltip("Open settings")
                    .on_click(move |_, _, _| icon_count.set(icon_count.get() + 1)),
            )
            .child(
                ToggleIconButton::new("alias-toggle", "Monitor", ActionIcon::Settings)
                    .selected(true)
                    .tooltip("Toggle monitor")
                    .on_change(move |value, _, _, _| toggle.set(Some(value))),
            )
            .child(
                WindowControlButton::new("alias-window", WindowAction::Minimize)
                    .tooltip("Minimize window")
                    .on_click(move |_, _, _| window_count.set(window_count.get() + 1)),
            )
            .child(
                WindowControlButton::new("alias-window-disabled", WindowAction::Maximize)
                    .disabled(true)
                    .on_click(move |_, _, _| disabled_count.set(disabled_count.get() + 1)),
            )
            .child(
                WorkspaceTab::new("alias-tab", "Graph")
                    .selected(true)
                    .tooltip("Graph workspace"),
            )
            .child(WorkspaceTab::new("alias-disabled-tab", "Devices").disabled(true))
    }
}

#[gpui_kit::test]
fn unified_builder_aliases_keep_choice_disabled_and_tooltip_contracts(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(gpui_kit::init);
    let clicks = Rc::new(Cell::new(0));
    let toggle = Rc::new(Cell::new(None));
    let (_, cx) = cx.add_window_view(|_, _| Aliases {
        clicks: clicks.clone(),
        toggle: toggle.clone(),
    });
    cx.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("alias-selected").checked(), Some(true));
        assert_eq!(window.find("alias-unselected").checked(), Some(false));
        assert_eq!(window.find("alias-click").checked(), Some(true));
        assert_eq!(window.find("alias-tab").selected(), Some(true));

        window.click("alias-click", cx);
        assert_eq!(clicks.get(), 1, "selected keeps the click handler live");
        window.click("alias-icon", cx);
        window.click("alias-window", cx);
        assert_eq!(clicks.get(), 3, "tooltips keep pointer routing");

        window.click("alias-toggle", cx);
        assert_eq!(toggle.get(), Some(false), "tooltip keeps on_change routing");
        assert_eq!(window.find("alias-toggle").focused(), Some(true));

        window.click("alias-window-disabled", cx);
        assert_eq!(clicks.get(), 3, "a disabled window control is inert");
        assert_eq!(window.find("alias-toggle").focused(), Some(true));

        window.click("alias-disabled-tab", cx);
        assert_eq!(
            window.find("alias-toggle").focused(),
            Some(true),
            "disabled() closes the tab's focus path"
        );
        window.click("alias-tab", cx);
        assert_eq!(
            window.find("alias-tab").focused(),
            Some(true),
            "selected() keeps the tab focusable and clickable"
        );
    });
}

struct RailHarness {
    selected: Rc<Cell<usize>>,
}

impl Render for RailHarness {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        use super::navigation::{RailNavItem, SIDE_RAIL_WIDTH, SideRail};
        let first = self.selected.clone();
        let second = self.selected.clone();
        let nav = div()
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_1))
            .child(
                RailNavItem::new("rail-item-0", "Inputs")
                    .icon(ActionIcon::Mic)
                    .tab()
                    .active(true)
                    .count(3, false)
                    .on_click(move |_, _, _| first.set(0)),
            )
            .child(
                RailNavItem::new("rail-item-1", "Clock")
                    .icon(ActionIcon::Clock)
                    .tab()
                    .active(false)
                    .count(12, true)
                    .on_click(move |_, _, _| second.set(1)),
            );
        div().size_full().child(
            SideRail::new("test-rail", "Devices")
                .width(SIDE_RAIL_WIDTH)
                .nav(nav),
        )
    }
}

#[gpui_kit::test]
fn side_rail_and_nav_items_preserve_bounds_selection_and_clicks(cx: &mut gpui_kit::TestAppContext) {
    use super::navigation::SIDE_RAIL_WIDTH;
    cx.update(gpui_kit::init);
    let selected = Rc::new(Cell::new(99));
    let (_, cx) = cx.add_window_view(|_, _| RailHarness {
        selected: selected.clone(),
    });
    cx.update(|window, cx| {
        window.render_frame(cx);
        let rail = window.find("test-rail").bounds();
        let first = window.find("rail-item-0").bounds();
        let second = window.find("rail-item-1").bounds();
        assert_eq!(rail.size.width, px(SIDE_RAIL_WIDTH));
        assert_eq!(first.size.height, px(36.));
        assert!(second.top() > first.bottom());
        assert_eq!(window.find("rail-item-0").selected(), Some(true));
        assert_eq!(window.find("rail-item-1").selected(), Some(false));
        window.click("rail-item-1", cx);
    });
    assert_eq!(selected.get(), 1);
}
