//! The media console's embedded cover: a decoded cover renders as a cached
//! GPU image, and the cache never accumulates across track changes — the
//! paint that misses a replaced cover releases its predecessor first.

use super::*;

use crate::service::{
    AnalysisCache, CoverPixels, MediaCard, MediaPhase, MediaSnapshot, TrackAnalysis,
};
use std::path::PathBuf;

use super::media_harness::media_card_cover as media_card;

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
