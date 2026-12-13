//! Embedded Figma and Tabler icons for UI actions.

use gpui_kit::{App, AssetSource, Result, SharedString};
pub use moiren_ui_kit::widgets::ActionIcon;
use std::borrow::Cow;

/// Embeds approved assets while retaining Kit assets for built-in controls.
pub(crate) struct ActionAssets;

/// Register at application startup, so font availability does not change the design.
pub(crate) fn register_fonts(cx: &App) -> Result<()> {
    cx.text_system()
        .add_fonts(vec![Cow::Borrowed(include_bytes!(
            "../../../assets/fonts/Inter.ttf"
        ))])
}

impl AssetSource for ActionAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        let bytes: Option<&'static [u8]> = match path {
            "figma-nodes/more.svg" => Some(include_bytes!("../../../assets/figma-nodes/more.svg")),
            "figma-nodes/input-port.svg" => {
                Some(include_bytes!("../../../assets/figma-nodes/input-port.svg"))
            }
            "figma-nodes/output-port.svg" => Some(include_bytes!(
                "../../../assets/figma-nodes/output-port.svg"
            )),
            "brand/mark.svg" => Some(include_bytes!(
                "../../../../../assets/logos/moiren-2c-mark-light.svg"
            )),
            "icons/mic.svg" => Some(include_bytes!("../../../assets/icons/mic.svg")),
            "icons/alert-triangle.svg" => {
                Some(include_bytes!("../../../assets/icons/alert-triangle.svg"))
            }
            "icons/volume.svg" => Some(include_bytes!("../../../assets/icons/volume.svg")),
            "icons/arrows-horizontal.svg" => Some(include_bytes!(
                "../../../assets/icons/arrows-horizontal.svg"
            )),
            "icons/wave-square.svg" => {
                Some(include_bytes!("../../../assets/icons/wave-square.svg"))
            }
            "icons/arrows-minimize.svg" => {
                Some(include_bytes!("../../../assets/icons/arrows-minimize.svg"))
            }
            "icons/door.svg" => Some(include_bytes!("../../../assets/icons/door.svg")),
            "icons/wall.svg" => Some(include_bytes!("../../../assets/icons/wall.svg")),
            "icons/chart-histogram.svg" => {
                Some(include_bytes!("../../../assets/icons/chart-histogram.svg"))
            }
            "icons/chevron-down.svg" => {
                Some(include_bytes!("../../../assets/icons/chevron-down.svg"))
            }
            "icons/list-details.svg" => {
                Some(include_bytes!("../../../assets/icons/list-details.svg"))
            }
            "icons/activity.svg" => Some(include_bytes!("../../../assets/icons/activity.svg")),
            "icons/radio.svg" => Some(include_bytes!("../../../assets/icons/radio.svg")),
            "icons/sliders.svg" => Some(include_bytes!("../../../assets/icons/sliders.svg")),
            "icons/wave.svg" => Some(include_bytes!("../../../assets/icons/wave.svg")),
            "icons/app.svg" => Some(include_bytes!("../../../assets/icons/app.svg")),
            "icons/repeat.svg" => Some(include_bytes!("../../../assets/icons/repeat.svg")),
            "icons/git-merge.svg" => Some(include_bytes!("../../../assets/icons/git-merge.svg")),
            "icons/clock.svg" => Some(include_bytes!("../../../assets/icons/clock.svg")),
            "icons/speaker.svg" => Some(include_bytes!("../../../assets/icons/speaker.svg")),
            "icons/route.svg" => Some(include_bytes!("../../../assets/icons/route.svg")),
            "icons/devices.svg" => Some(include_bytes!("../../../assets/icons/devices.svg")),
            "icons/chevron-left.svg" => {
                Some(include_bytes!("../../../assets/icons/chevron-left.svg"))
            }
            "icons/chevron-right.svg" => {
                Some(include_bytes!("../../../assets/icons/chevron-right.svg"))
            }
            "icons/zoom-scan.svg" => Some(include_bytes!("../../../assets/icons/zoom-scan.svg")),
            "icons/cursor-arrow.svg" => {
                Some(include_bytes!("../../../assets/icons/cursor-arrow.svg"))
            }
            "icons/hand-move.svg" => Some(include_bytes!("../../../assets/icons/hand-move.svg")),
            "icons/grip-vertical.svg" => {
                Some(include_bytes!("../../../assets/icons/grip-vertical.svg"))
            }
            "icons/minus.svg" => Some(include_bytes!("../../../assets/icons/minus.svg")),
            "icons/plus.svg" => Some(include_bytes!("../../../assets/icons/plus.svg")),
            "icons/arrow-left.svg" => Some(include_bytes!("../../../assets/icons/arrow-left.svg")),
            "icons/arrow-right.svg" => {
                Some(include_bytes!("../../../assets/icons/arrow-right.svg"))
            }
            "icons/check.svg" => Some(include_bytes!("../../../assets/icons/check.svg")),
            "icons/fader-scale.svg" => {
                Some(include_bytes!("../../../assets/icons/fader-scale.svg"))
            }
            "icons/loader-2.svg" => Some(include_bytes!("../../../assets/icons/loader-2.svg")),
            "icons/bolt-off.svg" => Some(include_bytes!("../../../assets/icons/bolt-off.svg")),
            "icons/cpu.svg" => Some(include_bytes!("../../../assets/icons/cpu.svg")),
            "icons/gauge.svg" => Some(include_bytes!("../../../assets/icons/gauge.svg")),
            "icons/player-play.svg" => {
                Some(include_bytes!("../../../assets/icons/player-play.svg"))
            }
            "icons/player-stop.svg" => {
                Some(include_bytes!("../../../assets/icons/player-stop.svg"))
            }
            "icons/player-record.svg" => {
                Some(include_bytes!("../../../assets/icons/player-record.svg"))
            }
            "icons/player-pause.svg" => {
                Some(include_bytes!("../../../assets/icons/player-pause.svg"))
            }
            "icons/playlist.svg" => Some(include_bytes!("../../../assets/icons/playlist.svg")),
            "icons/player-skip-back.svg" => {
                Some(include_bytes!("../../../assets/icons/player-skip-back.svg"))
            }
            "icons/player-skip-forward.svg" => Some(include_bytes!(
                "../../../assets/icons/player-skip-forward.svg"
            )),
            "icons/repeat-once.svg" => {
                Some(include_bytes!("../../../assets/icons/repeat-once.svg"))
            }
            "icons/arrows-shuffle.svg" => {
                Some(include_bytes!("../../../assets/icons/arrows-shuffle.svg"))
            }
            "icons/arrow-bar-to-right.svg" => Some(include_bytes!(
                "../../../assets/icons/arrow-bar-to-right.svg"
            )),
            "icons/playlist-add.svg" => {
                Some(include_bytes!("../../../assets/icons/playlist-add.svg"))
            }
            "icons/folder-plus.svg" => {
                Some(include_bytes!("../../../assets/icons/folder-plus.svg"))
            }
            "icons/clear-all.svg" => Some(include_bytes!("../../../assets/icons/clear-all.svg")),
            "icons/music.svg" => Some(include_bytes!("../../../assets/icons/music.svg")),
            "icons/settings.svg" => Some(include_bytes!("../../../assets/icons/settings.svg")),
            "icons/pencil.svg" => Some(include_bytes!("../../../assets/icons/pencil.svg")),
            "icons/trash.svg" => Some(include_bytes!("../../../assets/icons/trash.svg")),
            "icons/link.svg" => Some(include_bytes!("../../../assets/icons/link.svg")),
            "icons/unlink.svg" => Some(include_bytes!("../../../assets/icons/unlink.svg")),
            "icons/volume-off.svg" => Some(include_bytes!("../../../assets/icons/volume-off.svg")),
            "icons/x.svg" => Some(include_bytes!("../../../assets/icons/x.svg")),
            "icons/arrow-back-up.svg" => {
                Some(include_bytes!("../../../assets/icons/arrow-back-up.svg"))
            }
            "icons/adjustments.svg" => {
                Some(include_bytes!("../../../assets/icons/adjustments.svg"))
            }
            "icons/plug.svg" => Some(include_bytes!("../../../assets/icons/plug.svg")),
            "icons/users.svg" => Some(include_bytes!("../../../assets/icons/users.svg")),
            "figma-actions/plus.svg" => {
                Some(include_bytes!("../../../assets/figma-actions/plus.svg"))
            }
            "figma-actions/graph.svg" => {
                Some(include_bytes!("../../../assets/figma-actions/graph.svg"))
            }
            "figma-actions/minimize.svg" => {
                Some(include_bytes!("../../../assets/figma-actions/minimize.svg"))
            }
            "figma-actions/maximize.svg" => {
                Some(include_bytes!("../../../assets/figma-actions/maximize.svg"))
            }
            "figma-actions/close.svg" => {
                Some(include_bytes!("../../../assets/figma-actions/close.svg"))
            }
            _ => None,
        };
        match bytes {
            Some(bytes) => Ok(Some(Cow::Borrowed(bytes))),
            None => gpui_kit::assets::Assets.load(path),
        }
    }
    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        if path == "figma-actions" {
            Ok(["plus", "graph", "minimize", "maximize", "close"]
                .into_iter()
                .map(|name| format!("figma-actions/{name}.svg").into())
                .collect())
        } else {
            gpui_kit::assets::Assets.list(path)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every variant, so the asset regression test can enumerate all request
    /// sites instead of chasing scattered call sites.
    const ACTION_ICONS: &[ActionIcon] = &[
        ActionIcon::Plus,
        ActionIcon::Settings,
        ActionIcon::Graph,
        ActionIcon::Mixer,
        ActionIcon::Matrix,
        ActionIcon::Devices,
        ActionIcon::Minimize,
        ActionIcon::Maximize,
        ActionIcon::Close,
        ActionIcon::Cursor,
        ActionIcon::HandMove,
        ActionIcon::ZoomOut,
        ActionIcon::ZoomIn,
        ActionIcon::Wave,
        ActionIcon::Sliders,
        ActionIcon::ListDetails,
        ActionIcon::ChevronDown,
        ActionIcon::Play,
        ActionIcon::Stop,
        ActionIcon::Record,
        ActionIcon::Pause,
        ActionIcon::Pencil,
        ActionIcon::Trash,
        ActionIcon::Link,
        ActionIcon::Unlink,
        ActionIcon::Volume,
        ActionIcon::VolumeOff,
        ActionIcon::Check,
        ActionIcon::Cancel,
        ActionIcon::Restore,
        ActionIcon::Adjustments,
        ActionIcon::Plug,
        ActionIcon::Users,
        ActionIcon::Activity,
        ActionIcon::ArrowRight,
        ActionIcon::ZoomScan,
        ActionIcon::ArrowBarToRight,
        ActionIcon::RepeatOnce,
        ActionIcon::Repeat,
        ActionIcon::ArrowsShuffle,
    ];

    /// Every icon the node canvas and library can paint must resolve through
    /// this source; a name missed here falls through to the Kit bundle, which
    /// errors on every painted frame instead of skipping quietly.
    #[test]
    fn every_painted_node_icon_is_registered() {
        for template in crate::ui::pages::graph::node_catalog::NodeTemplate::ALL {
            let path = format!("icons/{}.svg", template.icon());
            assert!(
                ActionAssets.load(&path).ok().flatten().is_some(),
                "unregistered node icon asset: {path}"
            );
        }
        for name in ["more", "input-port", "output-port"] {
            let path = format!("figma-nodes/{name}.svg");
            assert!(
                ActionAssets.load(&path).ok().flatten().is_some(),
                "unregistered node icon asset: {path}"
            );
        }
    }

    /// The canvas editing toolbar paints icon-only tool and zoom buttons; a
    /// missing registration errors on every painted frame (see the node test
    /// above).
    #[test]
    fn toolbar_tool_icons_are_registered() {
        for name in ["cursor-arrow", "hand-move", "minus", "plus"] {
            let path = format!("icons/{name}.svg");
            assert!(
                ActionAssets.load(&path).ok().flatten().is_some(),
                "unregistered toolbar icon asset: {path}"
            );
        }
    }

    /// Reverse guard for the 2026-10 dead-asset prune (audit DC-3/DC-4): every
    /// svg kept in the embedded asset trees must be reachable from a real
    /// request site, and every enumerated request must resolve through this
    /// source. An asset nobody asks for is shipped binary weight with no
    /// consumer; re-add files together with the code path that paints them.
    #[test]
    fn every_icon_asset_has_a_request_path() {
        use std::collections::HashSet;

        use crate::ui::pages::graph::node_catalog::NodeTemplate;

        // Icon names painted by the canvas node cards come from the `NodeKind`
        // match in ui/pages/graph_canvas.rs; keep this list in sync there.
        // All of them are Tabler glyphs under icons/, so every card's kind
        // icon shares one box, padding and stroke weight.
        const CANVAS_NODE_ICONS: &[&str] = &[
            "mic",
            "git-merge",
            "app",
            "wave",
            "radio",
            "activity",
            "clock",
            "route",
            "volume",
            "arrows-horizontal",
            "wave-square",
            "arrows-minimize",
            "door",
            "wall",
            "chart-histogram",
            "list-details",
            "devices",
            "speaker",
            "playlist",
        ];
        // Assets the node painter requests straight from figma-nodes/ without
        // the name routing above: port anchors and the overflow marker.
        const FIGMA_NODE_ASSETS: &[&str] = &["input-port", "output-port", "more"];
        // Fixed paths outside the ActionIcon/canvas/catalog pipelines.
        const FIXED_REQUESTS: &[&str] = &[
            "icons/grip-vertical.svg", // graph application row's drag handle
            "icons/chevron-left.svg",  // sidebar collapse control
            "icons/chevron-right.svg", // sidebar collapse control
            "icons/zoom-scan.svg",     // inspector zoom-to-scan button
            "brand/mark.svg",          // toolbar brand mark
            "icons/arrow-left.svg",    // mixer strip: input row's source arrow
            "icons/arrow-right.svg",   // mixer strip: send enable/mute arrow
            "icons/check.svg",         // mixer strip: input dropdown checkbox
            "icons/fader-scale.svg",   // mixer strip: send PRE/POST tap toggle
            "icons/loader-2.svg",      // status bar: starting/stopping spinner
            "icons/bolt-off.svg",      // status bar: XRUN item
            "icons/cpu.svg",           // status bar: performance item
            "icons/gauge.svg",         // status bar: buffer/latency item
            // Media playlist card chips, painted by the card body (not via
            // ActionIcon): transport, play modes and list import/clear actions.
            "icons/player-skip-back.svg", // playlist card: previous-track chip
            "icons/player-skip-forward.svg", // playlist card: next-track chip
            "icons/repeat-once.svg",      // playlist card: repeat-one mode chip
            "icons/arrows-shuffle.svg",   // playlist card: shuffle mode chip
            "icons/arrow-bar-to-right.svg", // playlist card: sequential-play mode chip
            "icons/playlist-add.svg",     // playlist card: import files chip
            "icons/folder-plus.svg",      // playlist card: import folder chip
            "icons/clear-all.svg",        // playlist card: clear list chip
            "icons/music.svg",            // playlist card: default cover tile glyph
        ];
        // Design 18 node-card glyphs: the per-kind icons, the chip dropdown,
        // the recorder strip's transport affordances and
        // the alert the fault tooltip leads with.
        const DESIGN18_REQUESTS: &[&str] = &[
            "icons/alert-triangle.svg",
            "icons/volume.svg",
            "icons/arrows-horizontal.svg",
            "icons/wave-square.svg",
            "icons/arrows-minimize.svg",
            "icons/door.svg",
            "icons/wall.svg",
            "icons/chart-histogram.svg",
            "icons/chevron-down.svg",
            "icons/list-details.svg",
            "icons/player-record.svg",
            "icons/player-pause.svg",
        ];
        // The plugin editor strip rasterizes these at build time (build.rs) instead
        // of requesting them through the gpui AssetSource; assets/icons/manifest.json
        // keeps their provenance as it does for the other Tabler icons.
        const BUILD_TIME_ICONS: &[&str] = &["icons/pin.svg", "icons/arrows-maximize.svg"];

        let mut used: HashSet<String> = ACTION_ICONS
            .iter()
            .map(|icon| icon.path().to_string())
            .collect();
        used.extend(FIXED_REQUESTS.iter().map(|path| (*path).to_string()));
        used.extend(DESIGN18_REQUESTS.iter().map(|path| (*path).to_string()));
        for name in CANVAS_NODE_ICONS {
            used.insert(format!("icons/{name}.svg"));
        }
        for asset in FIGMA_NODE_ASSETS {
            used.insert(format!("figma-nodes/{asset}.svg"));
        }
        for template in NodeTemplate::ALL {
            used.insert(format!("icons/{}.svg", template.icon()));
        }

        for path in &used {
            assert!(
                ActionAssets.load(path).ok().flatten().is_some(),
                "icon request without a registered asset: {path}"
            );
        }

        // Only embedded trees are checked; assets/logos feeds build.rs' icon
        // pipeline and keeps its own provenance ledger.
        for dir in ["icons", "figma-nodes", "figma-actions"] {
            let entries = std::fs::read_dir(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("assets")
                    .join(dir),
            )
            .expect("embedded asset directory");
            for entry in entries {
                let name = entry.expect("asset entry").file_name();
                let name = name.to_string_lossy();
                if !name.ends_with(".svg") {
                    continue;
                }
                let path = format!("{dir}/{name}");
                if BUILD_TIME_ICONS.contains(&path.as_str()) {
                    continue;
                }
                assert!(
                    used.contains(&path),
                    "asset without a request path; delete it or register its consumer: {path}"
                );
            }
        }
    }
}
