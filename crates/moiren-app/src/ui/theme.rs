//! Shared theme and its Windows plugin-strip integration check.

pub use moiren_ui_kit::theme::*;

/// Changing mode reloads the shared palette even when already dark. Install
/// the workstation colors last, whichever desktop window opens first.
pub(super) fn install(window: &mut gpui_kit::Window, cx: &mut gpui_kit::App) {
    use gpui_kit::component::{Theme, ThemeMode};
    Theme::change(ThemeMode::Dark, Some(window), cx);
    apply_component_tokens(cx);
}

/// The plugin editor strip renders through GDI, so `moiren-plugin-host`
/// hand-copies these three tokens into `COLORREF` constants instead of
/// consuming the `Hsla` values. This is the only place that sees both sides,
/// so the drift guard lives here: a theme change turns it red and forces the
/// mirrors to be re-synced.
#[cfg(all(test, windows))]
mod plugin_strip_mirror_tests {
    use super::{border, fg, surface};
    use gpui_kit::Hsla;
    use moiren_plugin_host::STRIP_THEME_MIRRORS;

    /// `0xRRGGBB` form of a theme token, rounding channels the same way
    /// gpui's own hex serialization does (`(v * 255.0).round()`).
    fn theme_rgb8(color: Hsla) -> u32 {
        let rgba = color.to_rgb();
        let r = (rgba.r * 255.0).round() as u32;
        let g = (rgba.g * 255.0).round() as u32;
        let b = (rgba.b * 255.0).round() as u32;
        (r << 16) | (g << 8) | b
    }

    /// `0xRRGGBB` form of a COLORREF, which stores `0x00BBGGRR`.
    fn colorref_to_rgb(colorref: u32) -> u32 {
        let r = colorref & 0xff;
        let g = (colorref >> 8) & 0xff;
        let b = (colorref >> 16) & 0xff;
        (r << 16) | (g << 8) | b
    }

    #[test]
    fn strip_colors_mirror_theme_tokens() {
        assert_eq!(
            theme_rgb8(surface::PANEL),
            colorref_to_rgb(STRIP_THEME_MIRRORS.surface),
            "the plugin strip background must mirror theme::surface::PANEL; re-sync BG_COLOR in moiren-plugin-host's win.rs"
        );
        assert_eq!(
            theme_rgb8(border::DEFAULT),
            colorref_to_rgb(STRIP_THEME_MIRRORS.border),
            "the plugin strip divider must mirror theme::border::DEFAULT; re-sync DIVIDER_COLOR in moiren-plugin-host's win.rs"
        );
        assert_eq!(
            theme_rgb8(fg::PRIMARY),
            colorref_to_rgb(STRIP_THEME_MIRRORS.text),
            "the hovered strip icons must mirror theme::fg::PRIMARY; re-sync ICON_HOVER_COLOR in moiren-plugin-host's win.rs"
        );
    }
}

/// Prevents migrated legacy flat color aliases and `theme::controls::` color
/// aliases from creeping back into app UI or kit widget code. The aliases
/// remain temporarily re-exported in `moiren_ui_kit::theme` for one release
/// cycle, without `#[deprecated]`, so this test enforces zero new call sites.
#[cfg(test)]
mod semantic_token_guard_tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    const LEGACY_FLAT: &[&str] = &[
        "WINDOW_BG",
        "SURFACE",
        "SURFACE_4",
        "TRACK_FILL",
        "BORDER",
        "BORDER_STRONG",
        "HAIRLINE",
        "GRIP",
        "GRID_LINE",
        "GRID_MAJOR_LINE",
        "TEXT",
        "TEXT_MUTED",
        "TEXT_FAINT",
        "ON_DANGER",
        "ON_WARNING",
        "DANGER",
        "DANGER_WASH",
        "WARNING",
        "SIGNAL_DEVICE",
        "SIDECHAIN_ACTIVE",
        "NODE_SOURCE",
        "NODE_SINK",
        "METER_PEAK_ZONE",
    ];

    const LEGACY_CONTROLS: &[&str] = &[
        "RAISED",
        "FOCUS",
        "DISABLED",
        "ON_ACCENT",
        "PRIMARY",
        "PRIMARY_HOVER",
        "PRIMARY_PRESSED",
        "PRIMARY_MUTED",
        "DANGER_HOVER",
        "DANGER_PRESSED",
        "DANGER_DISABLED",
        "CONTROL_DISABLED",
        "TAB_DISABLED",
        "TRANSPARENT",
    ];

    fn collect_rs(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(dir).expect("read source dir") {
            let entry = entry.expect("dir entry");
            let path = entry.path();
            if path.is_dir() {
                collect_rs(&path, out);
            } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                out.push(path);
            }
        }
    }

    fn is_ident_char(b: u8) -> bool {
        b.is_ascii_alphanumeric() || b == b'_'
    }

    fn contains_qualified(src: &str, prefix: &str, name: &str) -> bool {
        let mut from = 0;
        while let Some(rel) = src[from..].find(prefix) {
            let start = from + rel + prefix.len();
            if src[start..].starts_with(name) {
                let end = start + name.len();
                let next = src.as_bytes().get(end).copied();
                if !next.is_some_and(is_ident_char) {
                    return true;
                }
            }
            from = start;
        }
        false
    }

    #[test]
    fn ui_sources_use_semantic_color_paths_instead_of_legacy_aliases() {
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let roots = [
            manifest_dir.join("src/ui"),
            manifest_dir
                .parent()
                .expect("crates dir")
                .join("desktop/moiren-ui-kit/src/widgets"),
        ];
        let mut files = Vec::new();
        for root in &roots {
            collect_rs(root, &mut files);
        }
        files.sort();

        let mut offenders = Vec::new();
        for file in files {
            let src = fs::read_to_string(&file).expect("read rs file");
            for (line_no, line) in src.lines().enumerate() {
                let code = line.split("//").next().unwrap_or(line);
                for name in LEGACY_FLAT {
                    if contains_qualified(code, "theme::", name) {
                        offenders.push(format!(
                            "{}:{}: theme::{name}",
                            file.display(),
                            line_no + 1
                        ));
                    }
                }
                for name in LEGACY_CONTROLS {
                    if contains_qualified(code, "theme::controls::", name) {
                        offenders.push(format!(
                            "{}:{}: theme::controls::{name}",
                            file.display(),
                            line_no + 1
                        ));
                    }
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "legacy color alias(es) found:\n{}",
            offenders.join("\n")
        );
    }
}
