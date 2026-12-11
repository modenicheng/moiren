//! Window-free pins for the media card's glyph decisions; the paint itself
//! is exercised by the canvas suites through `paint_node`.

// Via the nodes-level re-export, mirroring the transport-look tests, so the
// re-export has a consumer while no hot-layer painter reads these yet.
use super::super::{media_mode_glyph, media_mode_icon, media_play_glyph};
use crate::service::{MediaPhase, PlayMode};
use crate::ui::widgets::action_assets::ActionAssets;
use gpui_kit::AssetSource;

#[test]
fn media_play_glyph_rests_on_play_and_flips_to_pause_only_while_playing() {
    assert_eq!(media_play_glyph(MediaPhase::Stopped), "player-play");
    assert_eq!(media_play_glyph(MediaPhase::Paused), "player-play");
    assert_eq!(media_play_glyph(MediaPhase::Failed), "player-play");
    assert_eq!(media_play_glyph(MediaPhase::Playing), "player-pause");
}

#[test]
fn media_mode_glyph_gives_each_play_mode_its_own_icon() {
    let glyphs = [
        media_mode_glyph(PlayMode::Sequential),
        media_mode_glyph(PlayMode::SingleLoop),
        media_mode_glyph(PlayMode::ListLoop),
        media_mode_glyph(PlayMode::Shuffle),
    ];
    assert_eq!(glyphs[0], "arrow-bar-to-right");
    assert_eq!(glyphs[1], "repeat-once");
    assert_eq!(glyphs[2], "repeat");
    assert_eq!(glyphs[3], "arrows-shuffle");
    for (index, glyph) in glyphs.iter().enumerate() {
        for other in &glyphs[index + 1..] {
            assert_ne!(glyph, other, "two play modes share one glyph");
        }
    }
}

/// The inspector's play-mode options lead with the card's own mode icons:
/// one embedded Tabler glyph per mode, so the two surfaces never spell a
/// mode two ways.
#[test]
fn every_play_mode_option_leads_with_the_cards_mode_glyph() {
    for mode in [
        PlayMode::Sequential,
        PlayMode::SingleLoop,
        PlayMode::ListLoop,
        PlayMode::Shuffle,
    ] {
        let path: &'static str = media_mode_icon(mode).path();
        assert_eq!(
            path,
            format!("icons/{}.svg", media_mode_glyph(mode)),
            "{mode:?}"
        );
        assert!(
            ActionAssets.load(path).ok().flatten().is_some(),
            "unregistered play-mode icon: {path}"
        );
    }
}
