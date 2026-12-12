//! The media console's embedded cover: a decoded cover renders as a cached
//! GPU image, and the cache never accumulates across track changes — the
//! paint that misses a replaced cover releases its predecessor first.

use super::*;

use crate::service::{
    AnalysisCache, CoverPixels, MediaCard, MediaPhase, MediaSnapshot, Track, TrackAnalysis,
};
use moiren_core::graph::NodeKind;
use std::path::{Path, PathBuf};

/// A media card alone on a clear canvas with three tracks in its list. The
/// service is stopped before returning, so the crafted cover state below is
/// never overwritten by a later publish.
fn media_card(
    cx: &mut gpui_kit::TestAppContext,
) -> (
    Entity<StudioShell>,
    &mut gpui_kit::VisualTestContext,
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
    view.update(cx, |shell, cx| {
        shell.graph_view.node_positions.insert(node, (700., 400.));
        cx.notify();
    });
    wait_for_graph(&view, cx, |graph| graph.node(node).is_some());
    let track = |index: usize| Track {
        path: Path::new("C:/media").join(format!("t{index}.wav")),
        title: format!("Track {index}"),
        duration_secs: Some(180),
    };
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(crate::service::AppRequest::EditGraph(
                crate::service::GraphEdit::EditMedia {
                    node,
                    edit: crate::service::MediaEdit::AddTracks {
                        playlist: 0,
                        tracks: (0..3).map(track).collect(),
                        at: None,
                    },
                },
            ));
        });
    });
    wait_for_graph(&view, cx, |graph| {
        graph
            .node(node)
            .and_then(|entry| entry.media.as_ref())
            .and_then(|media| media.active())
            .is_some_and(|list| list.tracks.len() == 3)
    });
    finish_service(runtime);
    (view, cx, node)
}

/// A 2×2 cover whose four pixels differ, seeded so two calls never agree —
/// a swapped cover must change the card's cache key on content, not identity.
fn cover_pixels(seed: u8) -> CoverPixels {
    let mut rgba = Vec::with_capacity(2 * 2 * 4);
    for y in 0..2u32 {
        for x in 0..2u32 {
            rgba.extend_from_slice(&[seed + x as u8 * 40, seed + y as u8 * 40, seed, 255]);
        }
    }
    CoverPixels {
        width: 2,
        height: 2,
        rgba,
    }
}

/// The highlighted track's analysis carrying the cover. `TrackAnalysis`'s
/// identity field is private, so the crate's public constructor — a cache
/// insert — builds it.
fn analysis_with_cover(cover: CoverPixels) -> Arc<TrackAnalysis> {
    AnalysisCache::default().insert(
        PathBuf::from("C:/media/t0.wav"),
        None,
        Vec::new(),
        Some(cover),
    )
}

/// Puts the analysis on the node's media card (highlighting track 0) and
/// notifies, so the very next frame projects the cover into the console.
fn craft_cover(
    view: &Entity<StudioShell>,
    cx: &mut gpui_kit::VisualTestContext,
    node: moiren_core::graph::NodeId,
    analysis: Arc<TrackAnalysis>,
) {
    view.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            let snapshot = Arc::make_mut(&mut state.snapshot);
            let graph = Arc::make_mut(&mut snapshot.graph);
            graph.media.retain(|card| card.node != node);
            graph.media.push(MediaCard {
                node,
                phase: MediaPhase::Stopped,
                current: Some(0),
                missing: vec![],
                analysis: Some(analysis),
            });
            snapshot.media.retain(|entry| entry.node != node);
            snapshot.media.push(MediaSnapshot {
                node,
                phase: MediaPhase::Stopped,
                current: Some(0),
                position_ms: 0,
                duration_ms: Some(180_000),
                underruns: 0,
                error: None,
            });
        });
        cx.notify();
    });
}

#[gpui_kit::test]
fn a_covered_track_caches_one_image_and_repaints_it_across_frames(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, node) = media_card(cx);
    craft_cover(&view, cx, node, analysis_with_cover(cover_pixels(10)));
    render(cx);
    render(cx);
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.graph_view.shapes.borrow().cover_images(),
            1,
            "repeated frames reuse the single cached cover image"
        );
    });
}

/// Replacing the highlighted track's cover retires the previous pixels: the
/// next paint releases the old image on its way to caching the new one, so
/// a session of track changes never accumulates covers.
#[gpui_kit::test]
fn switching_covers_releases_the_old_image_and_keeps_a_single_entry(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, node) = media_card(cx);
    craft_cover(&view, cx, node, analysis_with_cover(cover_pixels(10)));
    render(cx);
    view.update(cx, |shell, _| {
        assert_eq!(shell.graph_view.shapes.borrow().cover_images(), 1);
    });
    craft_cover(&view, cx, node, analysis_with_cover(cover_pixels(120)));
    render(cx);
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.graph_view.shapes.borrow().cover_images(),
            1,
            "the replaced cover's image is released, the new one cached"
        );
    });
}

/// Without a cover the tile stays on the placeholder path: the frame renders
/// and nothing ever enters the image cache.
#[gpui_kit::test]
fn a_track_without_a_cover_renders_the_placeholder_without_cache_entries(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (view, cx, _node) = media_card(cx);
    render(cx);
    view.update(cx, |shell, _| {
        assert_eq!(
            shell.graph_view.shapes.borrow().cover_images(),
            0,
            "the placeholder path never enters the cover cache"
        );
    });
}
