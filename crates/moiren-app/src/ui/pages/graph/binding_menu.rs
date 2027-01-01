//! The binding chip's dropdown (design 18 B3): a popover under a source or
//! sink card's chip, using the same choices and sink groups as the
//! inspector ([`super::binding_choices`], issue #119).
//! Mounted at the shell root outside the cached canvas subtree, like the
//! detail window; the chip itself is canvas paint, so the menu hangs from
//! the rect the hit test reported. The menu box itself is shared with the
//! playlist menu ([`super::chip_menu`]).

use super::binding_choices::{BindingChoice, BindingRow, BindingTarget, SinkGroup, submit};
use super::chip_menu::{self, Ids, ROW_H};
use super::*;
use crate::ui::shell::controls;
use crate::ui::theme;
use crate::ui::widgets::actions::ActionButton;
use gpui_kit::{AnyElement, Bounds, Pixels, Window, px};
use moiren_core::graph::NodeId;

/// An open endpoint menu: the card it binds and the chip rect it hangs
/// from, in window pixels.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct BindingMenu {
    pub node: NodeId,
    pub anchor: Bounds<Pixels>,
}

/// This menu's ids, in the shared box's layout.
const IDS: Ids = Ids {
    page: "binding-menu-page",
    menu: "binding-menu",
    scrollbar: "scrollbar-binding-menu",
    scroll: "binding-menu-scroll",
};

/// A sink group heading's height with rows under it, and when it is empty.
const GROUP_H: f32 = 26.;
const GROUP_EMPTY_H: f32 = 44.;

/// Drops a menu whose card no longer exists (deleted or undone away) so
/// the occluding layer never outlives its anchor.
pub(crate) fn sync(shell: &mut StudioShell, cx: &Context<StudioShell>) {
    if let Some(menu) = shell.graph_view.binding_menu
        && shell
            .state
            .read(cx)
            .snapshot
            .graph
            .node(menu.node)
            .is_none()
    {
        shell.graph_view.binding_menu = None;
    }
}

/// One shared-list entry as a menu row button, under the menu's `chip-`
/// element-id namespace. Clear and creating a playback device are actions,
/// not bindings to select: they carry no current-entry emphasis.
fn row(this: Entity<StudioShell>, choice: BindingChoice) -> impl IntoElement {
    let id = SharedString::from(format!("chip-{}", choice.target.key()));
    let current = match &choice.target {
        BindingTarget::Clear | BindingTarget::CreateVirtualPlayback => None,
        _ => Some(choice.current),
    };
    ActionButton::menu_item(id, choice.label, current).on_click(move |_, _, cx| {
        this.update(cx, |shell, cx| {
            submit(shell, cx, choice.action.clone());
            shell.graph_view.binding_menu = None;
            cx.notify();
        })
    })
}

/// The "no resources" row, laid out like a choice row.
fn empty_row() -> Div {
    div()
        .h(px(ROW_H))
        .flex()
        .items_center()
        .px(px(theme::SPACE_2))
        .child(controls::label(t!("None available")))
}

pub(in crate::ui) fn sink_group_heading(group: SinkGroup, empty: bool) -> Div {
    let (icon, title) = match group {
        SinkGroup::Physical => (ActionIcon::Volume, t!("Physical outputs")),
        SinkGroup::VirtualMicrophones => (ActionIcon::Mic, t!("Virtual microphones")),
    };
    div()
        .flex()
        .flex_none()
        .flex_col()
        .justify_center()
        .h(px(if empty { GROUP_EMPTY_H } else { GROUP_H }))
        .px(px(theme::SPACE_2))
        .border_t_1()
        .border_color(theme::border::DEFAULT)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(theme::SPACE_1_5))
                .text_size(px(theme::TEXT_SM))
                .text_color(theme::fg::PRIMARY)
                .font_weight(FontWeight::SEMIBOLD)
                .child(
                    component::Icon::default()
                        .path(icon.path())
                        .size(px(theme::SPACE_3))
                        .text_color(theme::fg::SECONDARY),
                )
                .child(title),
        )
        .when(empty, |header| {
            header.child(controls::label(t!("None available")))
        })
}

pub(crate) fn overlay(
    shell: &StudioShell,
    window: &Window,
    cx: &Context<StudioShell>,
) -> AnyElement {
    let this = cx.entity();
    let Some(menu) = shell.graph_view.binding_menu else {
        return div().into_any_element();
    };
    let Some(rows) = binding_choices::picker_rows(
        &shell.state.read(cx).snapshot,
        menu.node,
        shell.graph_view.source_classes.get(&menu.node).copied(),
    ) else {
        return div().into_any_element();
    };
    let empty = rows.is_empty();
    let content_height: f32 = rows
        .iter()
        .map(|row| match row {
            BindingRow::Choice(_) => ROW_H,
            BindingRow::SinkGroup { empty: false, .. } => GROUP_H + theme::SPACE_0_5,
            BindingRow::SinkGroup { empty: true, .. } => GROUP_EMPTY_H + theme::SPACE_0_5,
        })
        .sum();
    let rows = rows
        .into_iter()
        .map(|entry| match entry {
            BindingRow::Choice(choice) => row(this.clone(), choice).into_any_element(),
            BindingRow::SinkGroup { group, empty } => {
                sink_group_heading(group, empty).into_any_element()
            }
        })
        .chain(empty.then(|| empty_row().into_any_element()));
    let close = this.clone();
    chip_menu::menu(
        IDS,
        menu.anchor,
        window,
        content_height,
        &shell.graph_view.binding_menu_scroll,
        move |cx| {
            close.update(cx, |shell, cx| {
                shell.graph_view.binding_menu = None;
                cx.notify();
            })
        },
        rows,
    )
}
