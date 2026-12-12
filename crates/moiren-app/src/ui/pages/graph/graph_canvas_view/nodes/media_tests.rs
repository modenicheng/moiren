//! Window-free pins for the media card's glyph decisions; the paint itself
//! is exercised by the canvas suites through `paint_node`.

// Via the nodes-level re-export, mirroring the transport-look tests, so the
// re-export has a consumer while no hot-layer painter reads these yet.
use super::super::{media_mode_glyph, media_mode_icon, media_play_glyph};
use super::warning_lead;
use crate::service::{MediaPhase, PlayMode};
use crate::ui::pages::graph::graph_canvas::MediaLayout;
use crate::ui::widgets::action_assets::ActionAssets;
use gpui_kit::{AssetSource, Bounds, point, size};

/// Every row's title starts at one left edge — the playing row no longer
/// yields a slot at its left, since the beat bars moved into the handle
/// slot — and the missing-file warning's icon sits at that edge, ahead of
/// the text it displaces.
#[test]
fn every_rows_title_starts_at_one_edge_and_the_warning_icon_leads_it() {
    let layout = MediaLayout::new(Bounds::new(point(0., 0.), size(220., 150.)), 1.);
    let first = layout.row(7, 0, 0.);
    let current = layout.row(7, 2, 0.);
    assert_eq!(
        first.title.bounds.origin.x, current.title.bounds.origin.x,
        "the current track's title must not shift for an animation slot"
    );
    let title_left = first.title.bounds.origin.x;
    let (icon, title) = warning_lead(first.bounds, first.title, 1.);
    assert_eq!(
        icon.origin.x, title_left,
        "the warning icon sits at the title column's left edge"
    );
    assert!(
        title.bounds.origin.x > icon.origin.x + icon.size.width,
        "the warning icon sits ahead of the title text"
    );
}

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

/// The card cache key's equality covers the console: two cards differing
/// only in the console's artist and peaks compare unequal (a landed
/// analysis rebuilds the cached canvas), and cards carrying the same
/// console readouts compare equal.
#[test]
fn card_media_equality_covers_the_console_field() {
    use std::sync::Arc;

    use crate::ui::pages::graph::graph_canvas::CardConsole;
    use crate::ui::pages::graph::graph_canvas::{CardMedia, CardTrack};

    let base = CardMedia {
        phase: MediaPhase::Stopped,
        mode: PlayMode::Sequential,
        playlist_name: "Playlist".into(),
        tracks: vec![CardTrack {
            title: "Track".into(),
            duration: "3:00".into(),
            missing: false,
        }],
        current: Some(0),
        importing: false,
        console: CardConsole::default(),
    };
    let mut tagged = base.clone();
    tagged.console.artist = Some("Anonym".into());
    tagged.console.peaks = Some(Arc::from(vec![1u8, 2, 3]));
    assert_ne!(base, tagged, "the console field must join the key");
    let same = tagged.clone();
    assert_eq!(tagged, same);
    let mut quieter = tagged.clone();
    quieter.console.peaks = None;
    assert_ne!(tagged, quieter);
}
