//! The playlist chip's dropdown: the media node's playlists as rows plus a
//! fixed "new playlist" row, anchored under the chip that opened it — the
//! binding chip menu ([`super::super::binding_menu`]) mirrored for the media
//! card. Mounted at the shell root outside the cached canvas subtree; the
//! chip itself is canvas paint, so the menu hangs from the rect the press
//! resolved off the published frame. The menu box itself is shared with the
//! binding menu ([`super::super::chip_menu`]).

use super::super::chip_menu::{self, Ids, ROW_H};
use super::super::*;
use crate::service::{AppRequest, GraphEdit, MediaEdit};
use crate::ui::widgets::action_assets::ActionIcon;
use crate::ui::widgets::actions::ActionButton;
use gpui_kit::{AnyElement, Bounds, Pixels, Window};
use moiren_core::graph::NodeId;

/// An open playlist menu: the media node it lists and the chip rect it
/// hangs from, in window pixels.
#[derive(Clone, Copy)]
pub(crate) struct PlaylistMenu {
    pub(crate) node: NodeId,
    /// The chip's window rect at open time.
    pub(crate) anchor: Bounds<Pixels>,
}

/// This menu's ids, in the shared box's layout.
const IDS: Ids = Ids {
    page: "playlist-menu-page",
    menu: "playlist-menu",
    scrollbar: "scrollbar-playlist-menu",
    scroll: "playlist-menu-scroll",
};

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
    ActionButton::menu_item(id, name, current).on_click(move |_, _, cx| {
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
    ActionButton::menu_item("playlist-menu-new", t!("New playlist"), None)
        .icon(ActionIcon::Plus)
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
    let Some(media) = shell
        .state
        .read(cx)
        .snapshot
        .graph
        .node(menu.node)
        .and_then(|entry| entry.media.as_ref())
    else {
        return div().into_any_element();
    };
    // One row per playlist plus the fixed trailing "New playlist" row.
    let content_height = (media.playlists.len() + 1) as f32 * ROW_H;
    let rows = media
        .playlists
        .iter()
        .enumerate()
        .map(|(index, list)| {
            row(
                this.clone(),
                menu.node,
                index,
                list.name.clone(),
                index == media.active,
            )
            .into_any_element()
        })
        .chain(std::iter::once(
            new_row(this.clone(), menu.node).into_any_element(),
        ));
    let close = this.clone();
    chip_menu::menu(
        IDS,
        menu.anchor,
        window,
        content_height,
        &shell.graph_view.playlist_menu_scroll,
        move |cx| {
            close.update(cx, |shell, cx| {
                shell.graph_view.playlist_menu = None;
                cx.notify();
            })
        },
        rows,
    )
}
