//! Action icon paths resolved by the application's asset source.
//!
//! Two embedded, license-clean sources feed these paths: Tabler Icons (MIT,
//! `assets/icons/`, one provenance entry per file in `manifest.json`) and the
//! approved Moiren Figma exports of Library / 00 Icons (`assets/figma-actions/`,
//! see its README). Only the brand mark comes from `assets/logos/`; functional
//! glyphs stay on those two sources, with the manifest-documented
//! `custom:fader-scale` as the single hand-drawn exception. Adding a variant
//! also needs its file in the application's `ActionAssets` whitelist — the
//! app's icon regression test rejects both an unregistered path and an
//! unreferenced file.

use crate::theme::controls;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::{IntoElement, px};

#[derive(Clone, Copy, Debug)]
pub enum ActionIcon {
    Plus,
    Settings,
    Graph,
    Mixer,
    Matrix,
    Devices,
    Minimize,
    Maximize,
    Close,
    Cursor,
    HandMove,
    ZoomOut,
    ZoomIn,
    Wave,
    Sliders,
    ListDetails,
    ChevronDown,
    Play,
    Stop,
    Record,
    Pause,
    Pencil,
    Trash,
    Link,
    Unlink,
    Volume,
    VolumeOff,
    Check,
    Cancel,
    Restore,
    Adjustments,
    Plug,
    Users,
    Activity,
    ArrowRight,
    ZoomScan,
    ArrowBarToRight,
    RepeatOnce,
    Repeat,
    ArrowsShuffle,
    Mic,
    ChevronLeft,
    ChevronRight,
    Playlist,
    Radio,
    ChartHistogram,
    Clock,
    GitMerge,
    ArrowsHorizontal,
    ArrowsMinimize,
    WaveSquare,
    Door,
    Wall,
    AlertTriangle,
    App,
    ArrowLeft,
    BoltOff,
    ClearAll,
    Cpu,
    FaderScale,
    FolderPlus,
    Gauge,
    GripVertical,
    Loader,
    Music,
    PlaylistAdd,
    Filter,
    DotsVertical,
}

impl ActionIcon {
    /// The asset path is a literal: every toolbar rebuild used to pay a
    /// format! allocation for a string that never varies per variant.
    pub fn path(self) -> &'static str {
        match self {
            Self::Plus => "figma-actions/plus.svg",
            Self::Settings => "icons/settings.svg",
            Self::Graph => "figma-actions/graph.svg",
            Self::Mixer => "icons/sliders.svg",
            Self::Matrix => "icons/route.svg",
            Self::Devices => "icons/devices.svg",
            Self::Minimize => "figma-actions/minimize.svg",
            Self::Maximize => "figma-actions/maximize.svg",
            Self::Close => "figma-actions/close.svg",
            Self::Cursor => "icons/cursor-arrow.svg",
            Self::HandMove => "icons/hand-move.svg",
            Self::ZoomOut => "icons/minus.svg",
            Self::ZoomIn => "icons/plus.svg",
            Self::Wave => "icons/wave.svg",
            Self::Sliders => "icons/sliders.svg",
            Self::ListDetails => "icons/list-details.svg",
            Self::ChevronDown => "icons/chevron-down.svg",
            Self::Play => "icons/player-play.svg",
            Self::Stop => "icons/player-stop.svg",
            Self::Record => "icons/player-record.svg",
            Self::Pause => "icons/player-pause.svg",
            Self::Pencil => "icons/pencil.svg",
            Self::Trash => "icons/trash.svg",
            Self::Link => "icons/link.svg",
            Self::Unlink => "icons/unlink.svg",
            Self::Volume => "icons/volume.svg",
            Self::VolumeOff => "icons/volume-off.svg",
            Self::Check => "icons/check.svg",
            Self::Cancel => "icons/x.svg",
            Self::Restore => "icons/arrow-back-up.svg",
            Self::Adjustments => "icons/adjustments.svg",
            Self::Plug => "icons/plug.svg",
            Self::Users => "icons/users.svg",
            Self::Activity => "icons/activity.svg",
            Self::ArrowRight => "icons/arrow-right.svg",
            Self::ZoomScan => "icons/zoom-scan.svg",
            Self::ArrowBarToRight => "icons/arrow-bar-to-right.svg",
            Self::RepeatOnce => "icons/repeat-once.svg",
            Self::Repeat => "icons/repeat.svg",
            Self::ArrowsShuffle => "icons/arrows-shuffle.svg",
            Self::Mic => "icons/mic.svg",
            Self::ChevronLeft => "icons/chevron-left.svg",
            Self::ChevronRight => "icons/chevron-right.svg",
            Self::Playlist => "icons/playlist.svg",
            Self::Radio => "icons/radio.svg",
            Self::ChartHistogram => "icons/chart-histogram.svg",
            Self::Clock => "icons/clock.svg",
            Self::GitMerge => "icons/git-merge.svg",
            Self::ArrowsHorizontal => "icons/arrows-horizontal.svg",
            Self::ArrowsMinimize => "icons/arrows-minimize.svg",
            Self::WaveSquare => "icons/wave-square.svg",
            Self::Door => "icons/door.svg",
            Self::Wall => "icons/wall.svg",
            Self::AlertTriangle => "icons/alert-triangle.svg",
            Self::App => "icons/app.svg",
            Self::ArrowLeft => "icons/arrow-left.svg",
            Self::BoltOff => "icons/bolt-off.svg",
            Self::ClearAll => "icons/clear-all.svg",
            Self::Cpu => "icons/cpu.svg",
            Self::FaderScale => "icons/fader-scale.svg",
            Self::FolderPlus => "icons/folder-plus.svg",
            Self::Gauge => "icons/gauge.svg",
            Self::GripVertical => "icons/grip-vertical.svg",
            Self::Loader => "icons/loader-2.svg",
            Self::Music => "icons/music.svg",
            Self::PlaylistAdd => "icons/playlist-add.svg",
            Self::Filter => "icons/filter.svg",
            Self::DotsVertical => "icons/dots-vertical.svg",
        }
    }

    pub fn element(self) -> impl IntoElement {
        // Kit's Icon resolves inherited text color before painting Svg. A bare
        // Svg with no explicit color silently skips painting in this GPUI version.
        Icon::default()
            .path(self.path())
            .with_size(Size::Size(px(controls::ICON)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `speaker.svg` was a second copy of the same Tabler volume glyph; the
    /// volume action keeps pointing at the canonical file.
    #[test]
    fn volume_resolves_to_the_canonical_volume_glyph() {
        assert_eq!(ActionIcon::Volume.path(), "icons/volume.svg");
    }
}
