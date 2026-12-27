//! Shared tokens for the approved v0.1.2 action components.
//! Interactive-state palette variants (hover/pressed/on-accent) live here,
//! alongside kit-only tokens; base colors shared with the workstation
//! palette are defined once in `theme.rs` (design 21 §1: one constant per
//! color value).
//!
//! Source: Moiren UI v0.1.2, Navigation & Actions, checked 2026-10-14.
//! The experimental graph theme is migrated as its components are replaced.
//!
//! The color names below are compatibility aliases of the Design System v2
//! semantic tokens (`theme::{surface, fg, border, accent, status}`): the kit's
//! action components and the app's not-yet-migrated call sites read them. New
//! code references the semantic module directly.
//!
//! One density: the action components size through [`ControlSize`] alone.
//! The former `Density` mode is gone (design decision 2026-12-27); the dense
//! slots that used to pinch a control with it read [`ControlSize::Xs`].

use gpui_kit::{Hsla, hsla};

pub const RAISED: Hsla = super::surface::RAISED;
/// The focus/accent purple, aliased from `border::FOCUS`.
pub const FOCUS: Hsla = super::border::FOCUS;
pub const DISABLED: Hsla = super::fg::DISABLED;
pub const ON_ACCENT: Hsla = super::fg::ON_ACCENT;
pub const PRIMARY: Hsla = super::accent::DEFAULT;
pub const PRIMARY_HOVER: Hsla = super::accent::HOVER;
pub const PRIMARY_PRESSED: Hsla = super::accent::PRESSED;
pub const PRIMARY_MUTED: Hsla = super::accent::MUTED;
pub const DANGER_HOVER: Hsla = super::status::DANGER_HOVER;
pub const DANGER_PRESSED: Hsla = super::status::DANGER_PRESSED;
pub const DANGER_DISABLED: Hsla = super::status::DANGER_DISABLED;
pub const CONTROL_DISABLED: Hsla = super::surface::DISABLED;
pub const TAB_DISABLED: Hsla = super::fg::TAB_DISABLED;
pub const CLOSE_PRESSED: Hsla = super::status::CLOSE_PRESSED;
/// The window close button's hover face: the danger fill.
pub const CLOSE_HOVER: Hsla = super::status::DANGER;
/// Ink on the close button's hover face. The white accent ink sinks into the
/// light danger red (WCAG 2.8:1); the dark ink clears AA on it (7.1:1), the
/// same swap the danger button skins made.
pub const CLOSE_HOVER_FG: Hsla = super::fg::ON_DANGER;
/// Ink on the close button's pressed face: the pressed red is dark enough
/// for the white accent ink to clear AA on it (6.1:1), so the press keeps
/// the window-control ink.
pub const CLOSE_PRESSED_FG: Hsla = super::fg::ON_ACCENT;
pub const INDICATOR: Hsla = hsla(0.104167, 0.307692, 0.94902, 1.0); // #f6f3ee
pub const TRANSPARENT: Hsla = hsla(0., 0., 0., 0.);
pub const FONT: &str = "Inter";
pub const RADIUS: f32 = super::radius::SM;
/// The approved action-component icon size, aliased from the theme's icon
/// ladder (design 21 §1.3) so both stay one source.
pub const ICON: f32 = super::ICON_MD;
pub const HIT_TARGET: f32 = super::size::HIT_TARGET;
pub const TOOLBAR: f32 = super::size::TOOLBAR;
/// The workspace tab's preferred width: its flex basis at rest, so the strip
/// keeps the approved uniform rhythm when the toolbar has room.
pub const TAB_WIDTH: f32 = 112.;
/// The workspace tab's shrink floor: padding (12+12) + icon (16) + gap (8)
/// plus a two-character label remnant. Below this the tab shows icon only.
pub const TAB_MIN_WIDTH: f32 = 72.;
pub const WINDOW_WIDTH: f32 = 46.;
pub const INDICATOR_SIZE: f32 = 4.;
pub const INDICATOR_INSET: f32 = 4.;

/// A semantic size, resolved here rather than at callsites.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ControlSize {
    /// The dense slot: the small control's height and type with the tighter
    /// padding a 248 px inspector column or a strip header needs. It takes
    /// over, as one deterministic size, what `Density::Compact` used to pinch.
    Xs,
    Small,
    #[default]
    Medium,
    Large,
}

#[derive(Clone, Copy)]
pub struct Metrics {
    pub height: f32,
    pub padding: f32,
    pub gap: f32,
    pub font: f32,
    pub line_height: f32,
}

impl ControlSize {
    /// Font size and line height come from the theme's type ladder so the
    /// action components and the workstation text share one source
    /// (FRONTEND §5.4): Xs is `UI/Label Small`, Small and Medium `UI/Label`,
    /// Large `UI/Body`. One ladder, no density variants: `size/control-sm`
    /// 28, `control-md` 32 and `control-lg` 36. Small keeps the small height
    /// and reads at the label size — the 12 px floor every Chinese-capable
    /// text holds (audit 03 §3.2, decision U1); only the dense Xs slot stays
    /// at 11 / 14. A `const fn`, so a layout constant can size a row off the
    /// ladder too.
    pub const fn metrics(self) -> Metrics {
        match self {
            Self::Xs => Metrics {
                height: 28.,
                padding: 6.,
                gap: 4.,
                font: super::TEXT_CAPTION,
                line_height: super::LINE_CAPTION,
            },
            Self::Small => Metrics {
                height: 28.,
                padding: 8.,
                gap: 4.,
                font: super::TEXT_SM,
                line_height: super::LINE_LABEL,
            },
            Self::Medium => Metrics {
                height: 32.,
                padding: 12.,
                gap: 8.,
                font: super::TEXT_SM,
                line_height: super::LINE_LABEL,
            },
            Self::Large => Metrics {
                height: 36.,
                padding: 16.,
                gap: 8.,
                font: super::TEXT_MD,
                line_height: super::LINE_BODY,
            },
        }
    }
}
