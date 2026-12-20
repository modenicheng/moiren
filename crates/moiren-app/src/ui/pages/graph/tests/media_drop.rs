//! External file drags onto media cards: the hover highlight, the import
//! dispatch a drop lands as, the drops that must stay silent, and the pure
//! pointer → media-card mapping. A real OS file drag cannot be simulated
//! headlessly, so the tests drive the same functions the canvas's
//! `ExternalPaths` listeners call and let the service publish the verdict.

use super::*;

use crate::service::{AppRequest, GraphEdit, MediaEdit, ServiceRuntime, Track};
use crate::ui::pages::graph::graph_canvas::HitTarget;
use crate::ui::pages::graph::media::drop as media_drop;
use crate::ui::pages::graph::media::drop::MediaDrop;
use moiren_core::graph::NodeKind;
use std::path::{Path, PathBuf};

/// A media card alone on a clear canvas, its service state settled,
/// carrying `tracks` fake entries (zero keeps the list empty).
fn media_card(
    cx: &mut gpui_kit::TestAppContext,
    tracks: usize,
) -> (
    Entity<StudioShell>,
    &mut VisualTestContext,
    ServiceRuntime,
    moiren_core::graph::NodeId,
) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    settle_panels(cx);
    let node = add_node(&view, cx, NodeKind::MediaPlaylist);
    // The default rig's fixed chain owns the fit layout's first band; a
    // media card parked at an explicit spot stays clear of every other
    // card and wire, so the pointer work below always answers the card.
    place_at(&view, cx, node, 700., 400.);
    if tracks > 0 {
        add_tracks(&view, cx, node, tracks);
    }
    (view, cx, runtime, node)
}

/// The fixed chain's Gain card, parked at an explicit spot for the drops
/// that must dispatch nothing.
fn gain_card(
    cx: &mut gpui_kit::TestAppContext,
) -> (
    Entity<StudioShell>,
    &mut VisualTestContext,
    ServiceRuntime,
    moiren_core::graph::NodeId,
) {
    let (view, cx, runtime) = test_shell(cx);
    cx.update(|window, _| window.resize(size(px(1440.), px(900.))));
    view.update(cx, |shell, cx| {
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        cx.notify();
    });
    settle_panels(cx);
    let node = wait_for(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell
                .state
                .read(cx)
                .snapshot
                .graph
                .graph
                .nodes()
                .iter()
                .find(|node| node.kind() == NodeKind::Gain)
                .map(|node| node.id())
        })
    });
    place_at(&view, cx, node, 700., 400.);
    (view, cx, runtime, node)
}

fn place_at(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    node: moiren_core::graph::NodeId,
    x: f32,
    y: f32,
) {
    view.update(cx, |shell, cx| {
        shell.graph_view.node_positions.insert(node, (x, y));
        cx.notify();
    });
    wait_for_graph(view, cx, |graph| graph.node(node).is_some());
}

/// Fills the card's active playlist with `count` fake tracks — the same
/// request the service dedupes and caps, minus the file scan.
fn add_tracks(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    node: moiren_core::graph::NodeId,
    count: usize,
) {
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::EditGraph(GraphEdit::EditMedia {
                node,
                edit: MediaEdit::AddTracks {
                    playlist: 0,
                    tracks: (0..count)
                        .map(|index| Track {
                            path: Path::new("C:/media").join(format!("t{index}.wav")),
                            title: format!("t{index}"),
                            duration_secs: None,
                        })
                        .collect(),
                    at: None,
                },
            }));
        });
    });
    wait_for_graph(view, cx, |graph| {
        graph
            .node(node)
            .and_then(|entry| entry.media.as_ref())
            .is_some_and(|media| {
                media
                    .active()
                    .is_some_and(|list| list.tracks.len() == count)
            })
    });
}

/// The card's projected media layout plus its projected track count.
fn media_layout(
    frame: &CanvasFrame,
    node: moiren_core::graph::NodeId,
) -> (crate::ui::pages::graph::graph_canvas::MediaLayout, usize) {
    let (card, layout) = frame
        .world
        .nodes
        .iter()
        .zip(&frame.nodes)
        .find(|(card, _)| card.node_id == Some(node))
        .expect("media card in the frame");
    let media = layout.media.as_ref().expect("media body layout");
    let tracks = card.media.as_ref().map_or(0, |media| media.tracks.len());
    (media.clone(), tracks)
}

/// A card's projected body rect in frame-local coordinates.
fn card_rect(frame: &CanvasFrame, node: moiren_core::graph::NodeId) -> Bounds<f32> {
    frame
        .nodes
        .iter()
        .zip(&frame.world.nodes)
        .find(|(_, card)| card.node_id == Some(node))
        .map(|(layout, _)| layout.card)
        .expect("card in the frame")
}

/// `card` grown by `pad` on every side (the port anchors sit on the edge).
fn grown(card: Bounds<f32>, pad: f32) -> Bounds<f32> {
    Bounds::new(
        card.origin - point(pad, pad),
        size(card.size.width + pad * 2., card.size.height + pad * 2.),
    )
}

/// The first grid position over blank canvas: nothing answers there.
fn blank_spot(frame: &CanvasFrame) -> Point<Pixels> {
    let step = 48.;
    for y in (0..f32::from(frame.bounds.size.height) as usize).step_by(step as usize) {
        for x in (0..f32::from(frame.bounds.size.width) as usize).step_by(step as usize) {
            let position = frame.bounds.origin + point(px(x as f32), px(y as f32));
            if frame
                .hit_test((f32::from(position.x), f32::from(position.y)))
                .is_none()
            {
                return position;
            }
        }
    }
    panic!("no blank canvas spot in the frame");
}

/// Turns a frame-local point into the window position the hit test wants.
fn window_point(frame: &CanvasFrame, local: (f32, f32)) -> Point<Pixels> {
    frame.bounds.origin + point(px(local.0), px(local.1))
}

/// A media card's list window center, in window coordinates.
fn list_center(frame: &CanvasFrame, node: moiren_core::graph::NodeId) -> Point<Pixels> {
    let (media, _) = media_layout(frame, node);
    frame.window_rect(media.list).center()
}

/// Whether the frame's hit test answers `position` with `hit`.
fn hits(frame: &CanvasFrame, position: Point<Pixels>, hit: impl Fn(&HitTarget) -> bool) -> bool {
    frame
        .hit_test((f32::from(position.x), f32::from(position.y)))
        .is_some_and(|target| hit(&target))
}

/// A drop on the media card under the pointer dispatches the import and
/// then dies as a highlight: the service answers with the node's one-shot
/// import result (the core driver owns no scan lanes and says so), and the
/// hover highlight does not outlive the drop.
#[gpui_kit::test]
fn a_file_dropped_on_a_media_card_imports_and_clears_the_highlight(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime, node) = media_card(cx, 0);
    let frame = canvas_frame(&view, cx);
    let position = list_center(&frame, node);
    view.update(cx, |shell, cx| media_drop::hover(shell, position, cx));
    assert_eq!(
        view.update(cx, |shell, _| shell.graph_view.media_drop),
        Some(MediaDrop { node }),
        "the pointer over the empty list window highlights the card"
    );
    let paths = [PathBuf::from("C:/x/a.wav")];
    view.update(cx, |shell, cx| {
        media_drop::drop(shell, &paths, position, cx)
    });
    assert!(
        view.update(cx, |shell, _| shell.graph_view.media_drop)
            .is_none(),
        "the drop consumed the highlight"
    );
    let summary = wait_for(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell.state.read(cx).snapshot.media_import_summary.clone()
        })
    });
    assert_eq!(summary.node, node, "the import landed on the hovered card");
    assert_eq!(summary.added, 0, "the core driver scans nothing");
    assert!(
        summary.cause.is_some(),
        "the core driver reports why nothing was imported"
    );
    finish_service(runtime);
}

/// The highlight follows the media card under the pointer, clears when the
/// pointer leaves every card (the OS drag is still over the window), and
/// can also be cleared by the drag-leave hook.
#[gpui_kit::test]
fn the_drop_highlight_tracks_the_card_and_dies_off_it(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, node) = media_card(cx, 2);
    let frame = canvas_frame(&view, cx);
    let blank = blank_spot(&frame);
    view.update(cx, |shell, cx| media_drop::hover(shell, blank, cx));
    assert_eq!(
        view.update(cx, |shell, _| shell.graph_view.media_drop),
        None,
        "blank canvas highlights nothing"
    );
    let position = list_center(&frame, node);
    view.update(cx, |shell, cx| media_drop::hover(shell, position, cx));
    assert_eq!(
        view.update(cx, |shell, _| shell.graph_view.media_drop),
        Some(MediaDrop { node }),
    );
    view.update(cx, |shell, cx| media_drop::hover(shell, blank, cx));
    assert_eq!(
        view.update(cx, |shell, _| shell.graph_view.media_drop),
        None,
        "moving the drag off every card clears the highlight"
    );
    view.update(cx, |shell, cx| media_drop::hover(shell, position, cx));
    view.update(cx, media_drop::clear);
    assert_eq!(
        view.update(cx, |shell, _| shell.graph_view.media_drop),
        None,
        "the drag-leave hook clears the highlight"
    );
    finish_service(runtime);
}

/// A drop over a Gain card dispatches nothing at all: no import request
/// reaches the service, and a gain card never highlights either.
#[gpui_kit::test]
fn a_drop_over_a_gain_card_never_reaches_the_service(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, node) = gain_card(cx);
    let frame = canvas_frame(&view, cx);
    let position = frame.window_rect(card_rect(&frame, node)).center();
    view.update(cx, |shell, cx| media_drop::hover(shell, position, cx));
    assert_eq!(
        view.update(cx, |shell, _| shell.graph_view.media_drop),
        None,
        "a non-media card never highlights"
    );
    let paths = [PathBuf::from("C:/x/a.wav")];
    view.update(cx, |shell, cx| {
        media_drop::drop(shell, &paths, position, cx)
    });
    // Give the service a bounded window to (wrongly) react; the drop must
    // have dispatched nothing.
    for _ in 0..5 {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            let snapshot = &shell.state.read(cx).snapshot;
            assert!(
                snapshot.media_import_summary.is_none(),
                "a gain card must not answer a file drop"
            );
            assert!(
                snapshot.media_imports.is_empty(),
                "a gain card must not start an import"
            );
        });
    }
    finish_service(runtime);
}

/// The pure pointer mapping: a media card answers everywhere its own body
/// does (transport slot, track row, the list's blank rest), while its
/// ports, a wire over blank canvas and a Gain card's body all stay out.
#[gpui_kit::test]
fn the_pointer_names_a_media_card_only_where_the_card_itself_answers(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, runtime, node) = media_card(cx, 2);
    // The fixed chain's Gain, parked to the right and fed by the media
    // card, so a real wire crosses the blank canvas between the two.
    let gain = wait_for(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell
                .state
                .read(cx)
                .snapshot
                .graph
                .graph
                .nodes()
                .iter()
                .find(|candidate| candidate.kind() == NodeKind::Gain)
                .map(|candidate| candidate.id())
        })
    });
    place_at(&view, cx, gain, 1150., 400.);
    view.update(cx, |shell, cx| {
        let (source, destination) = {
            let graph = &shell.state.read(cx).snapshot.graph.graph;
            let media_node = graph
                .nodes()
                .iter()
                .find(|candidate| candidate.id() == node)
                .expect("media node in the graph");
            let gain_node = graph
                .nodes()
                .iter()
                .find(|candidate| candidate.id() == gain)
                .expect("gain node in the graph");
            (media_node.outputs()[0].id(), gain_node.inputs()[0].id())
        };
        shell.state.update(cx, |state, _| {
            // The chain's gain input is already fed by the rig's source, and
            // input ports are single-connection: the drop-on-input edit the
            // canvas itself uses displaces that edge with ours.
            state.dispatch(AppRequest::EditGraph(GraphEdit::ConnectReplacing {
                source,
                destination,
            }))
        });
    });
    wait_for_graph(&view, cx, |graph| {
        graph.graph.edges().iter().any(|edge| edge.src() == node)
    });
    let frame = canvas_frame(&view, cx);
    let (media, tracks) = media_layout(&frame, node);

    // Transport slot: the play button answers, and it names the card.
    let transport = frame.window_rect(media.play).center();
    assert!(
        hits(&frame, transport, |hit| matches!(
            hit,
            HitTarget::Media { .. }
        )),
        "the transport slot is a media hit"
    );
    assert_eq!(media_drop::target(&frame, transport), Some(node));

    // Track row: the first row's body, not its handle or remove column.
    let row = media.row(tracks, 0, 0.).bounds;
    let row_point = window_point(
        &frame,
        (row.center().x, row.origin.y + row.size.height - 2.),
    );
    assert!(
        hits(&frame, row_point, |hit| matches!(
            hit,
            HitTarget::Media { .. }
        )),
        "the row body is a media hit"
    );
    assert_eq!(media_drop::target(&frame, row_point), Some(node));

    // The list window's blank rest below the two rows.
    let rest = window_point(&frame, (media.list.center().x, media.list.bottom() - 2.));
    assert!(
        hits(&frame, rest, |hit| matches!(hit, HitTarget::Media { .. })),
        "the list's blank rest is a media hit"
    );
    assert_eq!(media_drop::target(&frame, rest), Some(node));

    // The card's output port dot: hit testing answers a port, the drop
    // mapping declines it.
    let media_index = frame
        .world
        .nodes
        .iter()
        .position(|card| card.node_id == Some(node))
        .expect("media card in the frame");
    let port = window_point(&frame, frame.nodes[media_index].outputs[0]);
    assert!(
        hits(&frame, port, |hit| matches!(hit, HitTarget::Port(_))),
        "the port anchor answers as a port"
    );
    assert_eq!(media_drop::target(&frame, port), None);

    // The wire between the two cards: it crosses blank canvas, and the
    // drop mapping stays out of the wire's business.
    let media_rect = grown(card_rect(&frame, node), 12.);
    let gain_rect = grown(card_rect(&frame, gain), 12.);
    let near = |spot: (f32, f32), bounds: &Bounds<f32>| bounds.contains(&point(spot.0, spot.1));
    let wire = frame
        .wires
        .iter()
        .find(|geometry| {
            let first = *geometry.points.first().expect("wire points");
            let last = *geometry.points.last().expect("wire points");
            (near(first, &media_rect) && near(last, &gain_rect))
                || (near(first, &gain_rect) && near(last, &media_rect))
        })
        .expect("the media → gain wire in the frame");
    let middle = wire.points[wire.points.len() / 2];
    let wire_point = window_point(&frame, middle);
    assert!(
        hits(&frame, wire_point, |hit| matches!(hit, HitTarget::Wire(_))),
        "the wire midpoint answers as a wire"
    );
    assert_eq!(media_drop::target(&frame, wire_point), None);

    // The Gain card's body: a plain card hit, but never a drop target.
    let gain_point = frame.window_rect(card_rect(&frame, gain)).center();
    assert!(
        hits(&frame, gain_point, |hit| matches!(hit, HitTarget::Node(_))),
        "the gain body answers as a plain card"
    );
    assert_eq!(media_drop::target(&frame, gain_point), None);
    finish_service(runtime);
}

/// The hot layer's drop dress renders frames without panicking while a
/// card is highlighted — the empty list dresses the whole body, the filled
/// list dresses only its list window.
#[gpui_kit::test]
fn the_drop_highlight_paints_frames_without_panicking(cx: &mut gpui_kit::TestAppContext) {
    let (view, cx, runtime, node) = media_card(cx, 0);
    let frame = canvas_frame(&view, cx);
    let position = list_center(&frame, node);
    view.update(cx, |shell, cx| media_drop::hover(shell, position, cx));
    assert_eq!(
        view.update(cx, |shell, _| shell.graph_view.media_drop),
        Some(MediaDrop { node }),
    );
    render(cx);
    add_tracks(&view, cx, node, 2);
    render(cx);
    view.update(cx, media_drop::clear);
    render(cx);
    finish_service(runtime);
}
