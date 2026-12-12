//! Tests for the console-analysis data types: the LRU cache discipline, the
//! console-track resolution, cover decoding, and the identity-only equality.

use std::io::Cursor;

use crate::service::Track;

use super::*;

fn cache_with_paths(count: usize) -> AnalysisCache {
    let mut cache = AnalysisCache::default();
    for index in 0..count {
        cache.insert(
            PathBuf::from(format!("C:/music/{index}.mp3")),
            None,
            Vec::new(),
            None,
        );
    }
    cache
}

#[test]
fn inserting_past_the_cap_evicts_the_least_recently_used_entry() {
    let mut cache = cache_with_paths(AnalysisCache::CAP);
    assert!(
        cache
            .get(&PathBuf::from("C:/music/0.mp3"))
            .is_some_and(|entry| entry.peaks.is_empty()),
        "the oldest entry survives at capacity"
    );
    cache.insert(PathBuf::from("C:/music/new.mp3"), None, Vec::new(), None);
    assert_eq!(cache.entries.len(), AnalysisCache::CAP);
    assert!(cache.get(Path::new("C:/music/0.mp3")).is_none());
    assert!(cache.get(Path::new("C:/music/new.mp3")).is_some());
    assert!(cache.get(Path::new("C:/music/1.mp3")).is_some());
}

#[test]
fn get_does_not_count_as_a_use() {
    let mut cache = cache_with_paths(AnalysisCache::CAP);
    // Reading the oldest entry must not refresh its recency: the insert that
    // crosses the cap still evicts it (and not its neighbor).
    assert!(cache.get(Path::new("C:/music/0.mp3")).is_some());
    cache.insert(PathBuf::from("C:/music/new.mp3"), None, Vec::new(), None);
    assert!(cache.get(Path::new("C:/music/0.mp3")).is_none());
    assert!(cache.get(Path::new("C:/music/1.mp3")).is_some());
    assert!(cache.get(Path::new("C:/music/new.mp3")).is_some());
    assert_eq!(cache.entries.len(), AnalysisCache::CAP);
}

#[test]
fn reinserting_a_path_keeps_one_entry_and_refreshes_its_recency() {
    let mut cache = cache_with_paths(AnalysisCache::CAP);
    let replaced = cache.insert(
        PathBuf::from("C:/music/0.mp3"),
        Some("artist".into()),
        vec![7],
        None,
    );
    // The replacement kept the cache at capacity: one entry for the path,
    // not two.
    assert_eq!(cache.entries.len(), AnalysisCache::CAP);
    let cached = cache
        .get(Path::new("C:/music/0.mp3"))
        .expect("still cached");
    assert!(Arc::ptr_eq(&replaced, &cached));
    assert_eq!(cached.artist.as_deref(), Some("artist"));
    // The refreshed entry is now the most recent, so the next eviction takes
    // the untouched oldest entry instead.
    cache.insert(PathBuf::from("C:/music/new.mp3"), None, Vec::new(), None);
    assert!(cache.get(Path::new("C:/music/1.mp3")).is_none());
    assert!(cache.get(Path::new("C:/music/0.mp3")).is_some());
    assert!(cache.get(Path::new("C:/music/new.mp3")).is_some());
}

#[test]
fn epoch_advances_once_per_insert() {
    let mut cache = AnalysisCache::default();
    assert_eq!(cache.epoch(), 0);
    cache.insert(PathBuf::from("C:/a.mp3"), None, Vec::new(), None);
    assert_eq!(cache.epoch(), 1);
    cache.insert(PathBuf::from("C:/a.mp3"), None, Vec::new(), None);
    assert_eq!(cache.epoch(), 2);
}

#[test]
fn console_path_resolves_the_highlighted_track_of_the_active_list() {
    let mut media = MediaState::empty();
    let list = media.active_mut().expect("seeded list");
    list.tracks = vec![
        Track::from_path(&PathBuf::from("C:/music/a.mp3"), None),
        Track::from_path(&PathBuf::from("C:/music/b.mp3"), None),
    ];
    assert_eq!(
        console_path(&media, Some(1)),
        Some(Path::new("C:/music/b.mp3"))
    );
}

#[test]
fn console_path_is_none_without_a_highlight_or_an_active_list() {
    let mut media = MediaState::empty();
    let list = media.active_mut().expect("seeded list");
    list.tracks = vec![Track::from_path(&PathBuf::from("C:/music/a.mp3"), None)];
    assert_eq!(console_path(&media, None), None, "no highlight");
    assert_eq!(
        console_path(&media, Some(1)),
        None,
        "out-of-range highlight"
    );

    media.playlists.clear();
    assert_eq!(console_path(&media, Some(0)), None, "no active list");
}

/// A PNG of `width × height` filled with one RGBA color.
fn uniform_png(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
    let image = image::RgbaImage::from_pixel(width, height, image::Rgba(color));
    let mut bytes = Cursor::new(Vec::new());
    image
        .write_to(&mut bytes, image::ImageFormat::Png)
        .expect("encode png");
    bytes.into_inner()
}

/// A one-row PNG whose columns each carry one RGBA color.
fn column_png(colors: &[[u8; 4]]) -> Vec<u8> {
    let mut image = image::RgbaImage::new(colors.len() as u32, 1);
    for (x, color) in colors.iter().enumerate() {
        image.put_pixel(x as u32, 0, image::Rgba(*color));
    }
    let mut bytes = Cursor::new(Vec::new());
    image
        .write_to(&mut bytes, image::ImageFormat::Png)
        .expect("encode png");
    bytes.into_inner()
}

#[test]
fn a_uniform_cover_decodes_to_a_full_size_square_of_that_color() {
    let color = [12, 200, 77, 255];
    let cover = decode_cover(&uniform_png(2, 1, color)).expect("a valid png decodes");
    assert_eq!(cover.width, COVER_SIZE);
    assert_eq!(cover.height, COVER_SIZE);
    assert_eq!(cover.rgba.len(), (COVER_SIZE * COVER_SIZE * 4) as usize);
    for pixel in cover.rgba.as_chunks::<4>().0 {
        assert_eq!(pixel, &color);
    }
}

#[test]
fn a_three_column_cover_keeps_only_the_middle_column() {
    let red = [255, 0, 0, 255];
    let green = [0, 255, 0, 255];
    let blue = [0, 0, 255, 255];
    let cover = decode_cover(&column_png(&[red, green, blue])).expect("a valid png decodes");
    for pixel in cover.rgba.as_chunks::<4>().0 {
        assert_eq!(pixel, &green, "only the center column survives the crop");
    }
}

#[test]
fn garbage_cover_bytes_decode_to_nothing() {
    assert_eq!(decode_cover(b"not an image at all"), None);
}

/// The side limit is strict and checked before the decode allocates: one
/// pixel past it refuses the cover, however little the file compresses to.
#[test]
fn a_cover_past_the_side_limit_is_refused() {
    let color = [12, 200, 77, 255];
    let at_limit = uniform_png(MAX_COVER_SIDE, 1, color);
    assert!(
        decode_cover(&at_limit).is_some(),
        "a cover exactly at the limit still decodes"
    );
    let past_limit = uniform_png(MAX_COVER_SIDE + 1, 1, color);
    assert_eq!(
        decode_cover(&past_limit),
        None,
        "a cover past the limit is refused before it allocates"
    );
}

#[test]
fn empty_cover_bytes_decode_to_nothing() {
    assert_eq!(decode_cover(&[]), None);
}

#[test]
fn track_analysis_equality_is_identity_only() {
    // Construction goes through `new` because the identity token is private:
    // only the producing cache may mint fresh ids.
    let make = |id: u64| TrackAnalysis::new(id, Some("same".into()), Arc::from([1u8, 2, 3]), None);
    assert_eq!(make(1), make(1));
    assert_ne!(make(1), make(2), "a different id is a different analysis");
}
