//! The media playlist node's inspector section: playlist management, the
//! play-mode switch and the buffer presets are clicked through the real
//! window and asserted against the snapshot the service published back.

use super::*;

use crate::service::{AppRequest, BuiltinState, GraphEdit, MediaEdit, PlayMode};
use crate::ui::pages::graph::node_inspector::media_controls::buffer_preset_frames;
use gpui_kit::{App, Focusable};
use moiren_core::graph::{NodeId, NodeKind};
use moiren_engine::media::MediaSettings;

fn open_inspector(view: &Entity<StudioShell>, cx: &mut VisualTestContext, node: NodeId) {
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));
    view.update(cx, |shell, cx| {
        shell.selection.node = Some(node);
        shell.open_inspector();
        cx.notify();
    });
    settle_panels(cx);
}

#[gpui_kit::test]
fn the_inspector_creates_switches_and_deletes_playlists(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    let node = add_node(&view, cx, NodeKind::MediaPlaylist);
    open_inspector(&view, cx, node);
    cx.update(|window, _| {
        assert!(window.find("media-status").visible());
        assert!(window.find("media-mode-shuffle").visible());
        assert!(window.find("media-buffer-250").visible());
        // One list: no delete control may exist for it.
        assert!(window.try_find("media-playlist-delete-0").is_none());
    });

    // New playlist: appended under the seeded name, the active list stays.
    cx.update(|window, cx| window.click("media-playlist-new", cx));
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(node)
            .and_then(|node| node.media.as_ref())
            .is_some_and(|media| media.playlists.len() == 2)
    });
    let media = view.update(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .node(node)
            .unwrap()
            .media
            .clone()
            .unwrap()
    });
    assert_eq!(media.active, 0);
    assert_eq!(media.playlists[1].name, "Playlist");

    cx.update(|window, cx| window.click("media-playlist-1", cx));
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(node)
            .and_then(|node| node.media.as_ref())
            .is_some_and(|media| media.active == 1)
    });

    // Deleting the active list falls back to the remaining one, and the
    // last list never renders a delete control.
    cx.update(|window, cx| window.click("media-playlist-delete-1", cx));
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(node)
            .and_then(|node| node.media.as_ref())
            .is_some_and(|media| media.playlists.len() == 1)
    });
    render(cx);
    cx.update(|window, _| assert!(window.try_find("media-playlist-delete-0").is_none()));
    finish_service(runtime);
}

#[gpui_kit::test]
fn the_inspector_switches_the_play_mode(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    let node = add_node(&view, cx, NodeKind::MediaPlaylist);
    open_inspector(&view, cx, node);
    cx.update(|window, cx| window.click("media-mode-shuffle", cx));
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(node)
            .and_then(|node| node.media.as_ref())
            .is_some_and(|media| media.mode == PlayMode::Shuffle)
    });
    finish_service(runtime);
}

/// Every play-mode option leads with its icon, and the four options sit two
/// to a line: a glyph in front of each label is more than the column can
/// take three across, and a lone option on its own line would leave the
/// selector ragged.
#[gpui_kit::test]
fn the_play_mode_options_sit_two_to_a_line_behind_their_icons(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    let node = add_node(&view, cx, NodeKind::MediaPlaylist);
    open_inspector(&view, cx, node);
    let [row, sequential, repeat_one, repeat_all, shuffle] = cx.update(|window, _| {
        [
            window.find("media-mode").bounds(),
            window.find("media-mode-sequential").bounds(),
            window.find("media-mode-single_loop").bounds(),
            window.find("media-mode-list_loop").bounds(),
            window.find("media-mode-shuffle").bounds(),
        ]
    });
    for (name, option) in [
        ("sequential", sequential),
        ("repeat one", repeat_one),
        ("repeat all", repeat_all),
        ("shuffle", shuffle),
    ] {
        assert!(
            option.left() >= row.left()
                && option.right() <= row.right()
                && option.top() >= row.top()
                && option.bottom() <= row.bottom(),
            "{name} leaves the play-mode row: {option:?} outside {row:?}"
        );
    }
    // The first line, then the second.
    assert_eq!(sequential.top(), repeat_one.top());
    assert_eq!(repeat_all.top(), shuffle.top());
    assert!(
        repeat_all.top() > sequential.top(),
        "the options no longer fit one line: {sequential:?} {shuffle:?}"
    );
    // Two equal cells per line: the columns line up down the selector.
    assert_eq!(sequential.left(), repeat_all.left());
    assert_eq!(repeat_one.left(), shuffle.left());
    assert!(sequential.right() <= repeat_one.left());
    finish_service(runtime);
}

#[gpui_kit::test]
fn the_inspector_sets_a_buffer_preset_in_frames(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    let node = add_node(&view, cx, NodeKind::MediaPlaylist);
    open_inspector(&view, cx, node);
    let rate = view.update(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .audio_settings
            .processing
            .sample_rate
    });
    cx.update(|window, cx| window.click("media-buffer-250", cx));
    wait_for_graph(&view, cx, |graph| {
        graph.node(node).is_some_and(|node| {
            node.builtin
                == BuiltinState::MediaPlaylist(MediaSettings {
                    buffer_frames: buffer_preset_frames(250, rate),
                })
        })
    });
    finish_service(runtime);
}

#[test]
fn buffer_presets_convert_to_whole_frames_at_the_processing_rate() {
    assert_eq!(buffer_preset_frames(250, 48_000), 12_000);
    assert_eq!(buffer_preset_frames(100, 44_100), 4_410);
}

/// The node's playlist at `index` as `(id, name)`, read off the published
/// snapshot.
fn playlist_at(shell: &StudioShell, cx: &App, node: NodeId, index: usize) -> (u64, String) {
    let list = &shell
        .state
        .read(cx)
        .snapshot
        .graph
        .node(node)
        .unwrap()
        .media
        .as_ref()
        .unwrap()
        .playlists[index];
    (list.id, list.name.clone())
}

/// Dispatches one media edit for `node` straight to the service — the
/// same request the row's button sends, minus the pointer trip.
fn edit_media(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    node: NodeId,
    edit: MediaEdit,
) {
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::EditGraph(GraphEdit::EditMedia { node, edit }))
        })
    });
}

/// Enters the inline rename for row 0 and asserts the editor replaced the
/// name button with the input holding focus.
fn open_playlist_rename(view: &Entity<StudioShell>, cx: &mut VisualTestContext, node: NodeId) {
    cx.update(|window, cx| window.click("media-playlist-rename-0", cx));
    render(cx);
    cx.update(|window, cx| {
        assert!(window.find("media-playlist-name-input").visible());
        let handle = view.read_with(cx, |shell, cx| {
            shell
                .inspector
                .media_playlist_name
                .read(cx)
                .focus_handle(cx)
        });
        assert!(
            window.focused(cx).is_some_and(|focused| focused == handle),
            "the rename input must hold focus right after entering the edit"
        );
    });
    view.update(cx, |shell, cx| {
        let (first, _) = playlist_at(shell, cx, node, 0);
        assert_eq!(shell.inspector.media_playlist_editing, Some((node, first)));
    });
}

/// Clears the seeded name and types `text` into the focused rename input.
fn type_into_rename_input(cx: &mut VisualTestContext, text: &str) {
    cx.simulate_keystrokes("ctrl-a backspace");
    cx.simulate_input(text);
}

fn playlist_name(view: &Entity<StudioShell>, cx: &mut VisualTestContext, node: NodeId) -> String {
    view.update(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .node(node)
            .unwrap()
            .media
            .as_ref()
            .unwrap()
            .playlists[0]
            .name
            .clone()
    })
}

#[gpui_kit::test]
fn the_inspector_renames_a_playlist_inline_and_enter_commits(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    let node = add_node(&view, cx, NodeKind::MediaPlaylist);
    open_inspector(&view, cx, node);
    open_playlist_rename(&view, cx, node);

    type_into_rename_input(cx, "Road trip");
    cx.simulate_keystrokes("enter");
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(node)
            .and_then(|entry| entry.media.as_ref())
            .is_some_and(|media| media.playlists[0].name == "Road trip")
    });
    view.update(cx, |shell, _| {
        assert_eq!(shell.inspector.media_playlist_editing, None);
    });
    render(cx);
    cx.update(|window, _| assert!(window.try_find("media-playlist-name-input").is_none()));
    finish_service(runtime);
}

#[gpui_kit::test]
fn escape_cancels_the_playlist_rename_without_touching_the_name(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    let node = add_node(&view, cx, NodeKind::MediaPlaylist);
    open_inspector(&view, cx, node);
    open_playlist_rename(&view, cx, node);

    type_into_rename_input(cx, "Road trip");
    cx.simulate_keystrokes("escape");
    render(cx);
    view.update(cx, |shell, _| {
        assert_eq!(shell.inspector.media_playlist_editing, None);
        assert!(!shell.inspector.media_playlist_name_invalid);
    });
    assert_eq!(playlist_name(&view, cx, node), "Playlist");
    cx.update(|window, _| assert!(window.try_find("media-playlist-name-input").is_none()));
    finish_service(runtime);
}

#[gpui_kit::test]
fn an_empty_playlist_rename_cancels_instead_of_dispatching(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    let node = add_node(&view, cx, NodeKind::MediaPlaylist);
    open_inspector(&view, cx, node);
    open_playlist_rename(&view, cx, node);

    cx.simulate_keystrokes("ctrl-a backspace");
    cx.simulate_keystrokes("enter");
    render(cx);
    view.update(cx, |shell, _| {
        assert_eq!(shell.inspector.media_playlist_editing, None);
    });
    assert_eq!(playlist_name(&view, cx, node), "Playlist");
    finish_service(runtime);
}

#[gpui_kit::test]
fn an_over_long_playlist_rename_keeps_the_editor_and_shows_the_hint(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime) = test_shell(cx);
    let node = add_node(&view, cx, NodeKind::MediaPlaylist);
    open_inspector(&view, cx, node);
    open_playlist_rename(&view, cx, node);

    type_into_rename_input(cx, &"a".repeat(crate::service::MAX_PLAYLIST_NAME + 1));
    cx.simulate_keystrokes("enter");
    render(cx);
    view.update(cx, |shell, cx| {
        let (first, _) = playlist_at(shell, cx, node, 0);
        assert_eq!(shell.inspector.media_playlist_editing, Some((node, first)));
        assert!(shell.inspector.media_playlist_name_invalid);
    });
    cx.update(|window, _| assert!(window.find("media-playlist-rename-error").visible()));
    assert_eq!(playlist_name(&view, cx, node), "Playlist");

    // Trimming the value back under the limit commits and clears the hint.
    cx.simulate_keystrokes("backspace");
    cx.simulate_keystrokes("enter");
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(node)
            .and_then(|entry| entry.media.as_ref())
            .is_some_and(|media| media.playlists[0].name == "a".repeat(64).as_str())
    });
    render(cx);
    cx.update(|window, _| assert!(window.try_find("media-playlist-rename-error").is_none()));
    finish_service(runtime);
}

#[gpui_kit::test]
fn losing_focus_commits_the_playlist_rename(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    // Headless windows start inactive; an inactive window reports empty
    // focus paths, so the real Blur that commits the edit would never
    // dispatch (the mixer readout editors' tests activate for the same
    // reason).
    cx.update(|window, _| window.activate_window());
    let node = add_node(&view, cx, NodeKind::MediaPlaylist);
    open_inspector(&view, cx, node);
    open_playlist_rename(&view, cx, node);

    type_into_rename_input(cx, "Road trip");
    // Focus loss runs the same commit path as Enter. Buttons deliberately
    // keep focus on mousedown (`window.prevent_default()` in the button
    // component), so "clicking elsewhere" commits through whatever the
    // click focuses — here the blur is raised directly, the same way the
    // mixer readout editors test it.
    cx.update(|window, cx| {
        window.blur(cx);
        window.render_frame(cx);
    });
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(node)
            .and_then(|entry| entry.media.as_ref())
            .is_some_and(|media| media.playlists[0].name == "Road trip")
    });
    view.update(cx, |shell, _| {
        assert_eq!(shell.inspector.media_playlist_editing, None);
    });
    finish_service(runtime);
}

/// Removing another list shifts the rows under an open rename. The edit
/// follows its own list — it is held by id — and commits onto that list,
/// not onto whichever list now sits at the old row.
#[gpui_kit::test]
fn a_rename_follows_its_playlist_when_another_list_is_removed_mid_edit(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime) = test_shell(cx);
    let node = add_node(&view, cx, NodeKind::MediaPlaylist);
    open_inspector(&view, cx, node);
    for name in ["Second", "Third"] {
        edit_media(
            &view,
            cx,
            node,
            MediaEdit::AddPlaylist {
                name: name.to_owned(),
            },
        );
    }
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(node)
            .and_then(|entry| entry.media.as_ref())
            .is_some_and(|media| media.playlists.len() == 3)
    });
    let renamed = view
        .update(cx, |shell, cx| playlist_at(shell, cx, node, 2))
        .0;
    cx.update(|window, cx| window.click("media-playlist-rename-2", cx));
    render(cx);
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.inspector.media_playlist_editing,
            Some((node, renamed))
        );
    });

    // The delete buttons keep focus on mousedown, so removing the first
    // list while the editor is open commits nothing; the rows shift down.
    edit_media(&view, cx, node, MediaEdit::RemovePlaylist { playlist: 0 });
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(node)
            .and_then(|entry| entry.media.as_ref())
            .is_some_and(|media| media.playlists.len() == 2)
    });
    type_into_rename_input(cx, "Concert");
    cx.simulate_keystrokes("enter");
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(node)
            .and_then(|entry| entry.media.as_ref())
            .is_some_and(|media| {
                media
                    .playlists
                    .iter()
                    .map(|list| list.name.as_str())
                    .collect::<Vec<_>>()
                    == ["Second", "Concert"]
            })
    });
    view.update(cx, |shell, _| {
        assert_eq!(shell.inspector.media_playlist_editing, None);
    });
    finish_service(runtime);
}
