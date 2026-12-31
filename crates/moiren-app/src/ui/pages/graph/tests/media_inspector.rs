//! The media playlist node's inspector section: playlist management, the
//! play-mode switch, the buffer presets, the failure block's paint-time
//! translation and the shared clear confirmation are clicked or rendered
//! through the real window and asserted against the state the shell and the
//! service published back.

use super::*;

use crate::service::{AppRequest, BuiltinState, GraphEdit, MediaEdit, PlayMode, Track};
use crate::ui::inspector::node_inspector::media_controls::{
    buffer_preset_frames, media_error_text_in,
};
use gpui_kit::test::TestWindowExt;
use gpui_kit::{App, Focusable};
use moiren_core::graph::{NodeId, NodeKind};
use moiren_engine::media::MediaSettings;
use std::time::{Duration, Instant};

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
                .read(cx)
                .media_playlist_name
                .clone()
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
        assert_eq!(
            shell.inspector.read(cx).media_playlist_editing,
            Some((node, first))
        );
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
    view.update(cx, |shell, cx| {
        assert_eq!(shell.inspector.read(cx).media_playlist_editing, None);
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
    view.update(cx, |shell, cx| {
        assert_eq!(shell.inspector.read(cx).media_playlist_editing, None);
        assert!(!shell.inspector.read(cx).media_playlist_name_invalid);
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
    view.update(cx, |shell, cx| {
        assert_eq!(shell.inspector.read(cx).media_playlist_editing, None);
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
        assert_eq!(
            shell.inspector.read(cx).media_playlist_editing,
            Some((node, first))
        );
        assert!(shell.inspector.read(cx).media_playlist_name_invalid);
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
    view.update(cx, |shell, cx| {
        assert_eq!(shell.inspector.read(cx).media_playlist_editing, None);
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
    view.update(cx, |shell, cx| {
        assert_eq!(
            shell.inspector.read(cx).media_playlist_editing,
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
    view.update(cx, |shell, cx| {
        assert_eq!(shell.inspector.read(cx).media_playlist_editing, None);
    });
    finish_service(runtime);
}

/// The failed line's cause is a `fault_causes` catalog key and the media
/// section translates it at paint time. Pinned on the render helper: each of
/// the four keys a `MediaSnapshot.error` can carry must render exactly like
/// the locale-pinned lookup does (a catalog miss falls back to the English
/// key, so the zh assertion also proves the entry exists), and the English
/// rendering is the key itself. No zh wording is baked in here, so the
/// catalog stays free to reword.
#[test]
fn the_media_failure_cause_translates_at_paint() {
    for key in [
        "The media file could not be opened",
        "The media format is not supported",
        "Start audio before playback",
        "The media player is not available",
    ] {
        assert_ne!(
            crate::i18n_test_support::zh(key),
            key,
            "{key:?} has no zh-CN catalog entry"
        );
        assert_eq!(
            media_error_text_in(key, "zh-CN"),
            crate::i18n_test_support::zh(key),
            "{key:?} must translate like the locale-pinned lookup"
        );
        assert_eq!(
            media_error_text_in(key, "en"),
            key,
            "{key:?} must render its own English sentence"
        );
    }
}

/// Two fake tracks land in the node's active list, so the clear action has
/// something it may confirm.
fn add_two_tracks(view: &Entity<StudioShell>, cx: &mut VisualTestContext, node: NodeId) {
    let track = |name: &str| Track {
        path: std::path::Path::new("C:/media").join(format!("{name}.wav")),
        title: name.to_string(),
        duration_secs: None,
    };
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::EditGraph(GraphEdit::EditMedia {
                node,
                edit: MediaEdit::AddTracks {
                    playlist: 0,
                    tracks: vec![track("alpha"), track("beta")],
                    at: None,
                },
            }));
        });
    });
    wait_for_graph(view, cx, |graph| {
        graph
            .node(node)
            .and_then(|entry| entry.media.as_ref())
            .and_then(|media| media.active())
            .is_some_and(|list| list.tracks.len() == 2)
    });
}

/// The clear edits the shell's test ledger recorded for `node`, in order.
fn clears(view: &Entity<StudioShell>, cx: &mut VisualTestContext, node: NodeId) -> usize {
    view.update(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .dispatched
            .iter()
            .filter(|request| {
                matches!(
                    request,
                    AppRequest::EditGraph(GraphEdit::EditMedia {
                        node: cleared,
                        edit: MediaEdit::Clear { .. },
                    }) if *cleared == node
                )
            })
            .count()
    })
}

/// The active list's id for `node` off the published snapshot.
fn active_playlist(view: &Entity<StudioShell>, cx: &mut VisualTestContext, node: NodeId) -> u64 {
    view.update(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .node(node)
            .and_then(|entry| entry.media.as_ref())
            .and_then(|media| media.active())
            .map(|list| list.id)
            .expect("the node has an active list")
    })
}

/// How many times the inspector's cached panel actually rendered.
fn inspector_rebuilds(view: &Entity<StudioShell>, cx: &mut VisualTestContext) -> usize {
    view.read_with(cx, |shell, cx| {
        shell.inspector.read(cx).panel.read(cx).rebuild_count()
    })
}

/// Burns the one rebuild the sidebar host takes on the first shell
/// notification after a window refresh (the sidebar cache tests' `burn_in`),
/// so the counts the tests compare start from a settled cache.
fn settle_cached(view: &Entity<StudioShell>, cx: &mut VisualTestContext) {
    for _ in 0..4 {
        let stable = inspector_rebuilds(view, cx);
        view.update(cx, |_, cx| cx.notify());
        cached_frame(cx);
        if inspector_rebuilds(view, cx) == stable {
            return;
        }
    }
    panic!("the inspector panel never settled onto a cached frame");
}

/// The dialog gate is a paint input of the Files entries, so it must ride the
/// cached panel's key: opening and closing the import dialog each rebuild the
/// inspector exactly once, while a key-neutral notification replays. (The
/// accessibility snapshot carries no disabled fact in this stack, so the
/// cache transition — not the disabled skin — is the observable.)
#[gpui_kit::test]
fn the_import_entries_follow_the_dialog_gate_through_the_cached_panel(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime) = test_shell(cx);
    let node = add_node(&view, cx, NodeKind::MediaPlaylist);
    open_inspector(&view, cx, node);
    settle_cached(&view, cx);
    let settled = inspector_rebuilds(&view, cx);
    let row = cx.update(|window, _| window.find("media-import").bounds());

    view.update(cx, |shell, cx| {
        shell.graph_view.media_import_dialog = true;
        cx.notify();
    });
    cached_frame(cx);
    assert_eq!(
        inspector_rebuilds(&view, cx),
        settled + 1,
        "the dialog opening must rebuild the cached inspector: its entries read the gate"
    );
    assert!(cx.update(|window, _| window.find("media-import").visible()));
    assert_eq!(
        cx.update(|window, _| window.find("media-import").bounds()),
        row,
        "the gate repaint must not move the import row"
    );

    view.update(cx, |_, cx| cx.notify());
    cached_frame(cx);
    assert_eq!(
        inspector_rebuilds(&view, cx),
        settled + 1,
        "a key-neutral notification must replay the cached paint"
    );

    view.update(cx, |shell, cx| {
        shell.graph_view.media_import_dialog = false;
        cx.notify();
    });
    cached_frame(cx);
    assert_eq!(
        inspector_rebuilds(&view, cx),
        settled + 2,
        "the dialog closing must rebuild the cached inspector too"
    );
    finish_service(runtime);
}

/// The inspector's clear button runs the card's shared two-step
/// confirmation instead of bypassing it: the first press arms the shared
/// arming and dispatches nothing, and a press past the dead zone clears
/// exactly once.
#[gpui_kit::test]
fn the_inspector_clear_arms_then_confirms_with_the_shared_confirmation(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime) = test_shell(cx);
    let node = add_node(&view, cx, NodeKind::MediaPlaylist);
    add_two_tracks(&view, cx, node);
    open_inspector(&view, cx, node);
    let playlist = active_playlist(&view, cx, node);

    cx.update(|window, cx| window.click("media-clear", cx));
    view.read_with(cx, |shell, _| {
        let confirm = shell
            .graph_view
            .media_clear_confirm
            .expect("the first press arms the shared confirmation");
        assert_eq!((confirm.node, confirm.playlist), (node, playlist));
    });
    assert_eq!(
        clears(&view, cx, node),
        0,
        "the arming press dispatches nothing"
    );

    // Rewind the arming just past the 0.8 s dead zone: the deterministic
    // move the card's test uses, so this press confirms without depending on
    // how long the test spent between the two clicks (the pure boundaries
    // carry their own tests).
    view.update(cx, |shell, _| {
        shell
            .graph_view
            .media_clear_confirm
            .as_mut()
            .expect("the arming is still live")
            .armed_at = Instant::now() - Duration::from_millis(900);
    });
    cx.update(|window, cx| window.click("media-clear", cx));
    assert_eq!(
        clears(&view, cx, node),
        1,
        "the confirming press clears exactly once"
    );
    view.read_with(cx, |shell, _| {
        assert!(
            shell.graph_view.media_clear_confirm.is_none(),
            "the confirmation retires after it confirmed"
        );
    });
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(node)
            .and_then(|entry| entry.media.as_ref())
            .and_then(|media| media.active())
            .is_some_and(|list| list.tracks.is_empty())
    });
    finish_service(runtime);
}

/// The inspector's confirm face follows the one shared arming: arming through
/// the card's entry point (no click, so no full test refresh) must repaint
/// the cached panel, and the patience timer's restore must repaint it back.
/// These are the two transitions a confirm-key miss would freeze.
#[gpui_kit::test]
fn the_inspector_confirm_face_follows_the_shared_arming(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    let node = add_node(&view, cx, NodeKind::MediaPlaylist);
    add_two_tracks(&view, cx, node);
    open_inspector(&view, cx, node);
    settle_cached(&view, cx);
    let resting = moiren_i18n::t!("Clear list").into_owned();
    let question = moiren_i18n::t!("Clear?").into_owned();
    cx.update(|window, _| assert_eq!(window.find("media-clear").label(), Some(resting.as_str())));

    let playlist = active_playlist(&view, cx, node);
    let settled = inspector_rebuilds(&view, cx);
    view.update(cx, |shell, cx| {
        crate::ui::pages::graph::arm_media_clear(shell, node, playlist, cx);
    });
    cached_frame(cx);
    assert_eq!(
        inspector_rebuilds(&view, cx),
        settled + 1,
        "the arming must rebuild the cached inspector"
    );
    cx.update(|window, _| {
        assert_eq!(
            window.find("media-clear").label(),
            Some(question.as_str()),
            "the armed face shows the confirmation question"
        )
    });

    cx.executor()
        .advance_clock(crate::ui::pages::graph::media::clear::CLEAR_PATIENCE);
    cx.run_until_parked();
    cached_frame(cx);
    assert_eq!(
        inspector_rebuilds(&view, cx),
        settled + 2,
        "the patience restore must rebuild the cached inspector"
    );
    cx.update(|window, _| {
        assert_eq!(
            window.find("media-clear").label(),
            Some(resting.as_str()),
            "the resting face returns when the arming retires"
        )
    });
    assert_eq!(clears(&view, cx, node), 0, "the restore dispatches nothing");
    finish_service(runtime);
}

#[gpui_kit::test]
fn clear_sync_drops_an_expired_confirmation(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime) = test_shell(cx);
    let node = add_node(&view, cx, NodeKind::MediaPlaylist);
    add_two_tracks(&view, cx, node);
    let playlist = active_playlist(&view, cx, node);
    view.update(cx, |shell, cx| {
        shell.graph_view.media_clear_confirm =
            Some(crate::ui::pages::graph::media::clear::ClearConfirm {
                node,
                playlist,
                armed_at: std::time::Instant::now()
                    - crate::ui::pages::graph::media::clear::CLEAR_PATIENCE,
            });
        crate::ui::pages::graph::media::clear::sync(shell, cx);
        assert!(shell.graph_view.media_clear_confirm.is_none());
    });
    finish_service(runtime);
}
