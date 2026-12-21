//! Developer-only media playlist capture scenes.
use super::fixtures::{
    clear_media_overlays, inject_media_analysis, inject_media_card, inject_media_import,
    media_fixture, media_fixture_analysis, park_pointer,
};
use super::*;

/// `MOIREN_CAPTURE_MEDIA`: the media playlist card's interaction record,
/// one shot per state, the fixture node centered on the canvas. The card
/// states ride injected snapshot readings (see `inject_media_card`); the
/// reorder drag and the external file drag trace the real pointer paths so
/// the ghost row, the drop line and the vacated slot are the production
/// gestures' own geometry.
pub(super) async fn media_scenes(session: &CaptureSession<'_>, cx: &mut AsyncApp) {
    let CaptureSession {
        window,
        shell,
        directory,
        failed,
        capture,
    } = *session;
    use crate::service::MediaPhase;
    // The desk: Graph page, no sidebars, a fixed 1:1 camera.
    shell.update(cx, |shell, cx| {
        shell.set_page(Page::Graph, cx);
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        shell.selection.node = None;
        shell.selection.route = None;
        shell.selection.nodes.clear();
        shell.graph_view.camera = Camera {
            zoom: 1.,
            pan_x: 0.,
            pan_y: 0.,
            adjusted: true,
        };
        cx.notify();
    });
    let Some(node) = media_fixture(window, shell, (585., 300.), true, failed, cx).await else {
        return;
    };
    // 1. The resting card: seven tracks (five visible, overlay scrollbar),
    // the third file missing — a row inside the window, so the warning
    // reads without scrolling — and the first track selected.
    shell.update(cx, |shell, cx| {
        clear_media_overlays(shell, cx);
        inject_media_card(shell, cx, node, MediaPhase::Stopped, Some(0), vec![2], None);
    });
    capture(cx, directory.join("card.png"));
    // 2. The playing card: the second track sounding — beat bars in its
    // vacated handle slot, its highlight, and the transport clock at 0:42
    // into a 3:05 track. The injected analysis dresses the console: the
    // generated cover in its tile, the artist line under the title and the
    // peak columns in the waveform, played back in the category tint.
    let analysis = media_fixture_analysis();
    shell.update(cx, |shell, cx| {
        clear_media_overlays(shell, cx);
        inject_media_card(
            shell,
            cx,
            node,
            MediaPhase::Playing,
            Some(1),
            Vec::new(),
            Some((42_000, Some(185_000))),
        );
        inject_media_analysis(shell, cx, node, std::sync::Arc::clone(&analysis));
    });
    capture(cx, directory.join("card-playing.png"));
    // 2b. The seek preview: the same playing state with the pointer parked
    // over the waveform strip at ~70% — the hot layer's hover time cursor
    // and its bubble. Only a move is dispatched: with no audio session a
    // press would send a real seek request and fail the card.
    let seek_at = shell.read_with(cx, |shell, _| {
        shell.graph_view.canvas_frame.read().and_then(|frame| {
            let index = frame
                .world
                .nodes
                .iter()
                .position(|card| card.node_id == Some(node))?;
            let layout = frame.nodes[index].media.as_ref()?;
            let wave = frame.window_rect(layout.wave);
            Some(point(
                px(f32::from(wave.origin.x) + f32::from(wave.size.width) * 0.7),
                px(f32::from(wave.center().y)),
            ))
        })
    });
    let Some(seek_at) = seek_at else {
        failed.store(true, std::sync::atomic::Ordering::Relaxed);
        eprintln!("Capture: no canvas frame for the media seek shot");
        return;
    };
    let _ = window.update(cx, |_, window, cx| {
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: seek_at,
                pressed_button: None,
                ..Default::default()
            }),
            cx,
        );
    });
    capture(cx, directory.join("card-seek.png"));
    // Park the pointer on blank canvas beside the card so the hover preview
    // leaks into no later shot.
    let parked = shell.read_with(cx, |shell, _| {
        shell.graph_view.canvas_frame.read().and_then(|frame| {
            let index = frame
                .world
                .nodes
                .iter()
                .position(|card| card.node_id == Some(node))?;
            let card = frame.window_rect(frame.nodes[index].card);
            Some(point(
                px(f32::from(card.origin.x) - 80.),
                px(f32::from(card.origin.y) - 80.),
            ))
        })
    });
    park_pointer(window, parked, cx);
    // 2c. The clear action's armed confirmation — the warning face that
    // asks before the list goes. Armed directly: a real press would also
    // select the card, and no second press follows to clear anything.
    shell.update(cx, |shell, cx| {
        let playlist = shell
            .state
            .read(cx)
            .snapshot
            .graph
            .node(node)
            .and_then(|entry| entry.media.as_ref())
            .and_then(|media| media.active())
            .map(|list| list.id);
        if let Some(playlist) = playlist {
            graph::arm_media_clear(shell, node, playlist, cx);
        }
    });
    capture(cx, directory.join("card-confirm.png"));
    // 3. An import scanning into an empty list: a second, track-less media
    // node takes the center while the filled one steps out of the shot.
    let Some(empty) = media_fixture(window, shell, (-1000., -1000.), false, failed, cx).await
    else {
        return;
    };
    shell.update(cx, |shell, cx| {
        clear_media_overlays(shell, cx);
        inject_media_import(shell, cx, empty, 37);
        shell.graph_view.node_positions.insert(empty, (585., 300.));
        shell
            .graph_view
            .node_positions
            .insert(node, (-1000., -1000.));
        cx.notify();
    });
    capture(cx, directory.join("card-importing.png"));
    // 4. A reorder drag in flight, traced through the production pointer
    // path — press the first row's handle, move to the boundary between the
    // third and fourth rows — so the vacated source slot, the ghost row and
    // the drop line are the gesture's own geometry and `insert_at` comes
    // from the same hit math a user's drag resolves.
    shell.update(cx, |shell, cx| {
        clear_media_overlays(shell, cx);
        shell.graph_view.node_positions.insert(node, (585., 300.));
        shell
            .graph_view
            .node_positions
            .insert(empty, (-1000., -1000.));
        cx.notify();
    });
    settle(window, shell, None, failed, cx).await;
    let drag_points = shell.read_with(cx, |shell, _| {
        shell.graph_view.canvas_frame.read().and_then(|frame| {
            let index = frame
                .world
                .nodes
                .iter()
                .position(|card| card.node_id == Some(node))?;
            let layout = frame.nodes[index].media.as_ref()?;
            let card = frame.world.nodes[index].media.as_ref()?;
            let press = frame
                .window_rect(layout.row(card.tracks.len(), 0, 0.).handle)
                .center();
            let list = frame.window_rect(layout.list);
            let boundary = list.top() + px(3. * crate::ui::theme::card::MEDIA_ROW_H * layout.scale);
            Some((press, point(list.center().x, boundary)))
        })
    });
    let Some((press_at, drop_at)) = drag_points else {
        failed.store(true, std::sync::atomic::Ordering::Relaxed);
        eprintln!("Capture: no canvas frame for the media drag shot");
        return;
    };
    let _ = window.update(cx, |_, window, cx| {
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: press_at,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: drop_at,
                pressed_button: Some(MouseButton::Left),
                ..Default::default()
            }),
            cx,
        );
    });
    capture(cx, directory.join("card-drag.png"));
    // The drag left the pointer over a row title: once the overlays reset,
    // park it — left there, its tooltip rides along into the menu shot.
    shell.update(cx, clear_media_overlays);
    park_pointer(window, parked, cx);
    // 5. An OS file drag hovering the card: the hot layer's drop ring. The
    // highlight cannot be seeded directly (`MediaDrop` is module-private),
    // so the shot dispatches the event the platform itself delivers on a
    // drag enter, with a neutral path that is never submitted.
    let hovered = shell.read_with(cx, |shell, _| {
        shell.graph_view.canvas_frame.read().and_then(|frame| {
            let index = frame
                .world
                .nodes
                .iter()
                .position(|card| card.node_id == Some(node))?;
            Some(frame.window_rect(frame.nodes[index].card).center())
        })
    });
    let Some(hovered) = hovered else {
        failed.store(true, std::sync::atomic::Ordering::Relaxed);
        eprintln!("Capture: no canvas frame for the media drop-target shot");
        return;
    };
    let _ = window.update(cx, |_, window, cx| {
        window.dispatch_event(
            PlatformInput::FileDrop(gpui_kit::FileDropEvent::Entered {
                position: hovered,
                paths: gpui_kit::ExternalPaths(
                    [std::path::PathBuf::from(
                        "C:/Music/Ambient Sketch No 4.flac",
                    )]
                    .into_iter()
                    .collect(),
                ),
            }),
            cx,
        );
    });
    capture(cx, directory.join("card-drop-target.png"));
    let _ = window.update(cx, |_, window, cx| {
        window.dispatch_event(PlatformInput::FileDrop(gpui_kit::FileDropEvent::Exited), cx);
    });
    // 6. The playlist chip's menu: three lists, the second active.
    shell.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::EditGraph(
                crate::service::GraphEdit::EditMedia {
                    node,
                    edit: crate::service::MediaEdit::SetActivePlaylist { playlist: 1 },
                },
            ));
        });
    });
    settle(window, shell, None, failed, cx).await;
    let anchor = shell.read_with(cx, |shell, _| {
        shell.graph_view.canvas_frame.read().and_then(|frame| {
            let index = frame
                .world
                .nodes
                .iter()
                .position(|card| card.node_id == Some(node))?;
            let layout = frame.nodes[index].media.as_ref()?;
            Some(frame.window_rect(layout.playlist_chip))
        })
    });
    let Some(anchor) = anchor else {
        failed.store(true, std::sync::atomic::Ordering::Relaxed);
        eprintln!("Capture: no playlist chip in the canvas frame");
        return;
    };
    shell.update(cx, |shell, cx| {
        shell.graph_view.playlist_menu = Some(graph::PlaylistMenu { node, anchor });
        cx.notify();
    });
    capture(cx, directory.join("playlist-menu.png"));
    shell.update(cx, |shell, cx| {
        clear_media_overlays(shell, cx);
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::EditGraph(
                crate::service::GraphEdit::EditMedia {
                    node,
                    edit: crate::service::MediaEdit::SetActivePlaylist { playlist: 0 },
                },
            ));
        });
    });
    settle(window, shell, None, failed, cx).await;
    // 7. and 8. The inspector on the media node, sized so the media groups
    // and the playback buffer fit without scrolling; the second shot adds
    // the missing-files group.
    let inspector_viewport = cx.update(|cx| {
        let height = cx
            .displays()
            .iter()
            .map(|display| f32::from(display.bounds().size.height))
            .fold(900., f32::max)
            - 80.;
        size(px(1440.), px(height.clamp(900., 1180.)))
    });
    let _ = window.update(cx, |_, window, _| window.resize(inspector_viewport));
    shell.update(cx, |shell, cx| {
        // The filled node takes the center again, the empty import fixture
        // steps out: the shot reviews the inspector on a card the canvas
        // actually shows.
        shell.graph_view.node_positions.insert(node, (585., 300.));
        shell
            .graph_view
            .node_positions
            .insert(empty, (-1000., -1000.));
        shell.selection.nodes.insert(node);
        shell.selection.node = Some(node);
        shell.selection.route = None;
        shell.open_inspector();
        cx.notify();
    });
    settle(window, shell, None, failed, cx).await;
    shell.update(cx, |shell, cx| {
        clear_media_overlays(shell, cx);
        inject_media_card(
            shell,
            cx,
            node,
            MediaPhase::Stopped,
            Some(0),
            Vec::new(),
            None,
        );
    });
    capture(cx, directory.join("inspector.png"));
    shell.update(cx, |shell, cx| {
        inject_media_card(
            shell,
            cx,
            node,
            MediaPhase::Stopped,
            Some(0),
            vec![2, 5],
            None,
        );
    });
    capture(cx, directory.join("inspector-missing.png"));
    shell.update(cx, |shell, cx| {
        clear_media_overlays(shell, cx);
    });
}
