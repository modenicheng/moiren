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
    use super::{BORDER, SURFACE, TEXT};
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
            theme_rgb8(SURFACE),
            colorref_to_rgb(STRIP_THEME_MIRRORS.surface),
            "the plugin strip background must mirror theme::SURFACE; re-sync BG_COLOR in moiren-plugin-host's win.rs"
        );
        assert_eq!(
            theme_rgb8(BORDER),
            colorref_to_rgb(STRIP_THEME_MIRRORS.border),
            "the plugin strip divider must mirror theme::BORDER; re-sync DIVIDER_COLOR in moiren-plugin-host's win.rs"
        );
        assert_eq!(
            theme_rgb8(TEXT),
            colorref_to_rgb(STRIP_THEME_MIRRORS.text),
            "the hovered strip icons must mirror theme::TEXT; re-sync ICON_HOVER_COLOR in moiren-plugin-host's win.rs"
        );
    }
}
