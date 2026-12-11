//! The playlist chip's dropdown: the media node's playlists as rows plus a
//! fixed "new playlist" row, anchored under the chip that opened it — the
//! binding chip menu ([`super::binding_menu`]) mirrored for the media
//! card. Mounted at the shell root outside the cached canvas subtree; the
//! chip itself is canvas paint, so the menu hangs from the rect the press
//! resolved off the published frame.

use super::*;
use crate::service::{AppRequest, GraphEdit, MediaEdit};
use crate::ui::shell::controls;
use crate::ui::theme;
use crate::ui::widgets::action_assets::ActionIcon;
use crate::ui::widgets::actions::ButtonVariant;
use crate::ui::widgets::anchored_popover;
use crate::ui::widgets::occluding_page::{claim_presses, occluding_page};
use crate::ui::widgets::overlay_scrollbar::scroll_region;
use gpui_kit::base::ScrollbarAxis;
use gpui_kit::{AnyElement, Bounds, Pixels, Window, px};
use moiren_core::graph::NodeId;

/// An open playlist menu: the media node it lists and the chip rect it
/// hangs from, in window pixels.
#[derive(Clone, Copy)]
pub(crate) struct PlaylistMenu {
    pub(crate) node: NodeId,
    /// The chip's window rect at open time.
    pub(crate) anchor: Bounds<Pixels>,
}

const MENU_WIDTH: f32 = 260.;
const MENU_PAD: f32 = 4.;
/// A small-size action button's row height, for placing and clamping.
const ROW_H: f32 = 30.;
const MAX_HEIGHT: f32 = 340.;

/// Drops the menu whose node is gone from the snapshot or no longer
/// carries media state (deleted, undone away), so the occluding layer
/// never outlives its anchor — the same rule the binding menu syncs under.
pub(crate) fn sync(shell: &mut StudioShell, cx: &mut Context<StudioShell>) {
    let stale = shell.graph_view.playlist_menu.is_some_and(|menu| {
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .node(menu.node)
            .is_none_or(|entry| entry.media.is_none())
    });
    if stale {
        shell.graph_view.playlist_menu = None;
    }
}

/// One playlist as a menu row button. The list name is data, not UI copy:
/// it renders verbatim. `current` marks the active list with the primary
/// variant, the way the binding menu marks the live binding.
fn row(
    this: Entity<StudioShell>,
    node: NodeId,
    index: usize,
    name: String,
    current: bool,
) -> impl IntoElement {
    let id = SharedString::from(format!("playlist-menu-item-{index}"));
    controls::button(id, name)
        .variant(if current {
            ButtonVariant::Primary
        } else {
            ButtonVariant::Ghost
        })
        .full_width()
        .justify_start()
        .on_click(move |_, _, cx| {
            this.update(cx, |shell, cx| {
                shell.state.update(cx, |state, _| {
                    state.dispatch(AppRequest::EditGraph(GraphEdit::EditMedia {
                        node,
                        edit: MediaEdit::SetActivePlaylist { playlist: index },
                    }));
                });
                shell.graph_view.playlist_menu = None;
                cx.notify();
            })
        })
}

/// The fixed trailing row: appends a list under the service's default name
/// (the same one the inspector's "New playlist" button uses) and closes.
fn new_row(this: Entity<StudioShell>, node: NodeId) -> impl IntoElement {
    controls::button("playlist-menu-new", t!("New playlist"))
        .variant(ButtonVariant::Ghost)
        .icon(ActionIcon::Plus)
        .full_width()
        .justify_start()
        .on_click(move |_, _, cx| {
            this.update(cx, |shell, cx| {
                shell.state.update(cx, |state, _| {
                    state.dispatch(AppRequest::EditGraph(GraphEdit::EditMedia {
                        node,
                        edit: MediaEdit::AddPlaylist {
                            name: "Playlist".to_owned(),
                        },
                    }));
                });
                shell.graph_view.playlist_menu = None;
                cx.notify();
            })
        })
}

/// Reads `graph_view.playlist_menu`; an absent menu (or one whose node
/// lost its media state before the sync ran) renders an empty div.
pub(crate) fn overlay(
    shell: &StudioShell,
    window: &Window,
    cx: &Context<StudioShell>,
) -> AnyElement {
    let this = cx.entity();
    let Some(menu) = shell.graph_view.playlist_menu else {
        return div().into_any_element();
    };
    let lists = shell
        .state
        .read(cx)
        .snapshot
        .graph
        .node(menu.node)
        .and_then(|entry| entry.media.as_ref())
        .map(|media| {
            (
                media.active,
                media
                    .playlists
                    .iter()
                    .map(|list| list.name.clone())
                    .collect::<Vec<_>>(),
            )
        });
    let Some((active, names)) = lists else {
        return div().into_any_element();
    };
    // Hang the menu under the chip, flipping above it when the window
    // bottom is too close, and keep it inside the window sideways. The
    // width never shrinks below the chip's own.
    let viewport = window.viewport_size();
    let width = MENU_WIDTH.max(f32::from(menu.anchor.size.width));
    let height = ((names.len() + 1) as f32 * ROW_H + 2. * MENU_PAD).min(MAX_HEIGHT);
    let placed = anchored_popover::under_anchor(menu.anchor, width, height, viewport);
    let rows = names
        .into_iter()
        .enumerate()
        .map(|(index, name)| {
            row(this.clone(), menu.node, index, name, index == active).into_any_element()
        })
        .collect::<Vec<_>>();
    let close = this.clone();
    occluding_page(
        "playlist-menu-page",
        true,
        move |cx| {
            close.update(cx, |shell, cx| {
                shell.graph_view.playlist_menu = None;
                cx.notify();
            })
        },
        claim_presses(
            // The menu box clips; the scrolling happens on an inner container
            // so the bar overlay can pin beside it as a sibling.
            div()
                .id("playlist-menu")
                .absolute()
                .left(px(placed.left))
                .top(px(placed.top))
                .w(px(width))
                .max_h(px(height))
                .flex()
                .flex_col()
                .rounded(px(theme::RADIUS_MD))
                .bg(theme::SURFACE)
                .border_1()
                .border_color(theme::BORDER_STRONG)
                .overflow_hidden()
                .child(
                    scroll_region(
                        "scrollbar-playlist-menu",
                        &shell.graph_view.playlist_menu_scroll,
                        ScrollbarAxis::Vertical,
                        div()
                            .id("playlist-menu-scroll")
                            .max_h(px(height))
                            .flex()
                            .flex_col()
                            .gap(px(theme::SPACE_0_5))
                            .p(px(MENU_PAD))
                            .track_scroll(&shell.graph_view.playlist_menu_scroll)
                            .restrict_scroll_to_axis()
                            .overflow_y_scroll()
                            .children(rows)
                            .child(new_row(this, menu.node)),
                    )
                    .max_h(px(height)),
                )
                .gpui_test_observe(),
        ),
    )
}
