//! The canvas context menu (design alignment round 2026-11-08): over a
//! node it offers the tint palette plus the identity actions — delete,
//! inspector, rename — and over the background it offers arrange. Same
//! dismissal chrome as the settings ValueMenu and the session popover: an
//! occluding shell-root page closes on any press outside the menu (the
//! menu claims its own subtree) and Escape closes it — on the graph page
//! via the canvas cancel path that `keep_graph_focus` keeps alive.

use super::*;
use crate::service::{AppRequest, GraphEdit, NODE_TINT_COUNT};
use crate::ui::shell::controls;
use crate::ui::theme;
use crate::ui::widgets::actions::ControlSize;
use crate::ui::widgets::anchored_popover::under_anchor;
use crate::ui::widgets::layout::PopoverSurface;
use crate::ui::widgets::occluding_page::{claim_presses, occluding_page};
use gpui_kit::{AnyElement, Bounds, Window, point, px, size};

const MENU_WIDTH: f32 = 176.;
/// One identity-action row: the shell `button()` helper's small height.
const ROW_H: f32 = ControlSize::Small.metrics().height;
/// The tint swatches' edge, node-tint-auto and the palette alike.
const SWATCH: f32 = 16.;

pub(crate) fn overlay(
    shell: &StudioShell,
    window: &Window,
    cx: &Context<StudioShell>,
) -> AnyElement {
    let Some(menu) = shell.graph_view.context_menu else {
        return div().into_any_element();
    };
    let this = cx.entity();
    let viewport = window.viewport_size();
    let width = MENU_WIDTH.min(f32::from(viewport.width) - 2. * theme::POPOVER_VIEWPORT_MARGIN);
    // Hang the menu under the pointer, flipping above it when the window
    // bottom is too close, and keep it inside the window sideways — the
    // same placement every anchored popover uses. The anchor is the click
    // point itself (a zero-size rect); only the placement moved, not the
    // items, their order or the dismissal.
    let (x, y) = menu.at();
    let height = menu_height(&menu);
    let placed = under_anchor(
        Bounds {
            origin: point(px(x), px(y)),
            size: size(px(0.), px(0.)),
        },
        width,
        height,
        viewport,
    );

    let close = this.clone();
    let mut body = match menu {
        ContextMenu::Node { node, .. } => {
            // The palette sits in the menu itself: one right click reaches
            // the swatches, no second click to unfold them first.
            let mut rows = color_row(this.clone(), node, shell, cx);
            rows.push(
                div()
                    .h(px(theme::HAIRLINE_W))
                    .w_full()
                    .bg(theme::border::HAIRLINE)
                    .into_any_element(),
            );
            rows.extend(action_rows(this.clone(), node));
            rows
        }
        ContextMenu::Background { .. } => arrange_row(this.clone()),
    };
    // The face is the kit's menu popover (p4 gap2 r6, strong edge over the
    // overlay surface); the positioned element around it keeps the id tests
    // address, the occlusion and the press claim.
    let mut surface = PopoverSurface::menu("context-menu-surface").width(width);
    surface = surface.children(body.drain(..));
    let list = claim_presses(
        div()
            .id("context-menu")
            .absolute()
            .left(px(placed.left))
            .top(px(placed.top))
            .occlude()
            .child(surface)
            .gpui_test_observe(),
    );

    occluding_page(
        "context-menu-page",
        true,
        move |cx| {
            close.update(cx, |shell, cx| {
                shell.graph_view.context_menu = None;
                cx.notify();
            })
        },
        list,
    )
}

impl ContextMenu {
    /// The window-space anchor point.
    pub(crate) fn at(&self) -> (f32, f32) {
        match self {
            Self::Node { at, .. } | Self::Background { at } => *at,
        }
    }
}

/// The menu's height per kind, for placing it: the swatch row, the hairline
/// and the three identity rows over a node, or the single arrange row over
/// the background — plus the kit menu face's own padding (p4) and border.
/// Kept in step with the rows `overlay` builds.
fn menu_height(menu: &ContextMenu) -> f32 {
    let rows = match menu {
        ContextMenu::Node { .. } => SWATCH + theme::HAIRLINE_W + 3. * ROW_H + 4. * theme::SPACE_0_5,
        ContextMenu::Background { .. } => ROW_H,
    };
    rows + 2. * theme::SPACE_1 + 2. * theme::HAIRLINE_W
}

/// The identity actions over a node: delete, inspector, rename — the same
/// effects the detail window and the inspector offered, now reachable in
/// place. The tint palette rides above them, straight in the menu. Delete
/// on a card inside the current band removes the whole band in one undo
/// step (`delete_node_or_band`).
fn action_rows(this: Entity<StudioShell>, node: moiren_core::graph::NodeId) -> Vec<AnyElement> {
    use controls::*;
    vec![
        button("context-menu-delete", t!("Delete node"))
            .icon(ActionIcon::Trash)
            .full_width()
            .justify_start()
            .variant(ButtonVariant::Ghost)
            .on_click({
                let this = this.clone();
                move |_, _, cx| {
                    this.update(cx, |shell, cx| {
                        shell.delete_node_or_band(node, cx);
                        shell.graph_view.context_menu = None;
                        cx.notify();
                    });
                }
            }),
        button("context-menu-inspector", t!("Inspector"))
            .icon(ActionIcon::ZoomScan)
            .full_width()
            .justify_start()
            .variant(ButtonVariant::Ghost)
            .on_click({
                let this = this.clone();
                move |_, _, cx| {
                    this.update(cx, |shell, cx| {
                        shell.select_single_node(node);
                        shell.open_inspector();
                        shell.graph_view.context_menu = None;
                        cx.notify();
                    });
                }
            }),
        button("context-menu-rename", t!("Rename"))
            .icon(ActionIcon::Pencil)
            .full_width()
            .justify_start()
            .variant(ButtonVariant::Ghost)
            .on_click({
                move |_, window, cx| {
                    this.update(cx, |shell, cx| {
                        shell.select_single_node(node);
                        shell.open_inspector();
                        shell.begin_node_rename(node, window, cx);
                        shell.graph_view.context_menu = None;
                        cx.notify();
                    });
                }
            }),
    ]
    .into_iter()
    .map(|row| row.into_any_element())
    .collect()
}

/// The tint palette plus the automatic (category) swatch, moved over from
/// the retired detail window: picking a swatch applies it and closes the
/// menu.
fn color_row(
    this: Entity<StudioShell>,
    node: moiren_core::graph::NodeId,
    shell: &StudioShell,
    cx: &Context<StudioShell>,
) -> Vec<AnyElement> {
    let current: Option<u8> = shell
        .state
        .read(cx)
        .snapshot
        .graph
        .node(node)
        .and_then(|entry| entry.tint);
    let mut row = div()
        .id("context-menu-colors")
        .flex()
        .items_center()
        .gap(px(theme::SPACE_1));
    row = row.child(
        div()
            .id("node-tint-auto")
            .size(px(16.))
            .rounded(px(theme::RADIUS_SM))
            .border_1()
            .border_color(if current.is_none() {
                theme::fg::PRIMARY
            } else {
                theme::border::STRONG
            })
            .gpui_test_observe()
            .when(current.is_none(), |v| {
                v.bg(theme::surface::INTERACTIVE).child(
                    div()
                        // 3 px margin centers the 8 px check inside the
                        // 16 px swatch under its 1 px border (off the
                        // spacing grid by construction).
                        .m(px(3.))
                        .size(px(8.))
                        .rounded(px(theme::radius::XS))
                        .bg(theme::border::FOCUS.opacity(0.5)),
                )
            })
            .on_click({
                let this = this.clone();
                move |_, _, cx| {
                    this.update(cx, |shell, cx| {
                        shell.state.update(cx, |state, _| {
                            state.dispatch(AppRequest::EditGraph(GraphEdit::SetNodeTint {
                                node,
                                tint: None,
                            }))
                        });
                        shell.graph_view.context_menu = None;
                        cx.notify();
                    });
                }
            }),
    );
    for index in 0..NODE_TINT_COUNT {
        let tint = theme::node_tint(index).expect("palette covers the count");
        let selected = current == Some(index);
        row = row.child(
            div()
                .id(SharedString::from(format!("node-tint-{index}")))
                .size(px(16.))
                .rounded(px(theme::RADIUS_SM))
                .bg(tint)
                .when(selected, |v| v.border_1().border_color(theme::fg::PRIMARY))
                .gpui_test_observe()
                .on_click({
                    let this = this.clone();
                    move |_, _, cx| {
                        this.update(cx, |shell, cx| {
                            shell.state.update(cx, |state, _| {
                                state.dispatch(AppRequest::EditGraph(GraphEdit::SetNodeTint {
                                    node,
                                    tint: Some(index),
                                }))
                            });
                            shell.graph_view.context_menu = None;
                            cx.notify();
                        });
                    }
                }),
        );
    }
    vec![row.into_any_element()]
}

/// The background action: arrange the graph into DAG layers and fit the
/// camera (item 3's trigger).
fn arrange_row(this: Entity<StudioShell>) -> Vec<AnyElement> {
    use controls::*;
    vec![
        button("context-menu-arrange", t!("Arrange"))
            .full_width()
            .justify_start()
            .variant(ButtonVariant::Ghost)
            .on_click(move |_, _, cx| {
                this.update(cx, |shell, cx| {
                    shell.arrange_graph(cx);
                    shell.graph_view.context_menu = None;
                    cx.notify();
                });
            })
            .into_any_element(),
    ]
}
