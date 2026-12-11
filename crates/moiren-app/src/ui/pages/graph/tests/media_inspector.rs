//! The media playlist node's inspector section: playlist management, the
//! play-mode switch and the buffer presets are clicked through the real
//! window and asserted against the snapshot the service published back.

use super::*;

use crate::service::{BuiltinState, PlayMode};
use crate::ui::pages::graph::node_inspector::media_controls::buffer_preset_frames;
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
