//! The text roles (FRONTEND.md §5.4): one role resolves family, size, line
//! height and weight together, and [`RoleText::text_role`] applies it whole,
//! so a call site never assembles a role from four loose constants again.
//!
//! Two weight ladders, no others: the UI face (Inter, with the Microsoft
//! YaHei fallback for Chinese) uses only **400 / 700** — YaHei carries no
//! 500 or 600 step and snaps a 500 to 400 and a 600 to 700, so a mixed
//! Chinese / Latin line set at 500 or 600 rendered two weights at once. The
//! mono face (Cascadia Mono) uses **400 / 600** for the readout and the
//! value roles.

use gpui_kit::{FontWeight, Styled, px};

use super::typography::{FONT_MONO, FONT_UI, TextStyle};

/// One text role from the role table. The roles are primitives: they do
/// not change any existing dense readout by themselves — a call site adopts
/// a role, and the size it then renders is the role's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextRole {
    /// `UI/Title`: reserved for the gallery; one step above the heading.
    Title,
    /// `UI/Heading`: page, device and tray titles, empty-state titles.
    Heading,
    /// `UI/Body`: root body text, phase words, Large buttons.
    Body,
    /// `UI/Label`: labels, buttons, names, status items, popover rows.
    Label,
    /// The emphasized label: strip names, section / group titles, kickers,
    /// captions, badges, the active tab.
    LabelStrong,
    /// `UI/Label Small`: the tray binding row only (its 14 px box is
    /// derived from the flyout height).
    LabelSm,
    /// `Mono/Metric Small` at the 10 px floor: rulers, channel tags,
    /// mixer / send readouts, chip and port hints, scales.
    MetricXs,
    /// `Mono/Metric`: canvas dial readouts, the property row's mono value,
    /// tray readouts.
    MetricSm,
    /// Mono digits at the label size: status-bar readouts, panel thread
    /// rates / CPU / alerts, media clocks.
    Metric,
    /// `Mono/Value`: dial / fader values, recording clocks, strip gain.
    Value,
}

/// The resolved style of `role`: family, size, line height and weight.
#[inline]
pub const fn style(role: TextRole) -> TextStyle {
    let (family, size, line_height, weight) = match role {
        TextRole::Title => (FONT_UI, 20., 26., FontWeight::BOLD),
        TextRole::Heading => (FONT_UI, 15., 20., FontWeight::BOLD),
        TextRole::Body => (FONT_UI, 13., 18., FontWeight::NORMAL),
        TextRole::Label => (FONT_UI, 12., 16., FontWeight::NORMAL),
        TextRole::LabelStrong => (FONT_UI, 12., 16., FontWeight::BOLD),
        TextRole::LabelSm => (FONT_UI, 11., 14., FontWeight::NORMAL),
        TextRole::MetricXs => (FONT_MONO, 10., 12., FontWeight::NORMAL),
        TextRole::MetricSm => (FONT_MONO, 11., 14., FontWeight::NORMAL),
        TextRole::Metric => (FONT_MONO, 12., 16., FontWeight::NORMAL),
        TextRole::Value => (FONT_MONO, 12., 16., FontWeight::SEMIBOLD),
    };
    TextStyle {
        family,
        size,
        line_height,
        weight,
    }
}

/// Applies a [`TextRole`] whole: family, size, line box and weight in one
/// call, on any styled element.
pub trait RoleText: Styled + Sized {
    fn text_role(self, role: TextRole) -> Self {
        let style = style(role);
        self.font_family(style.family)
            .text_size(px(style.size))
            .line_height(px(style.line_height))
            .font_weight(style.weight)
    }
}

impl<T: Styled + Sized> RoleText for T {}

#[cfg(test)]
mod tests {
    use super::*;

    /// The weight ladders are closed: the UI face never leaves 400 / 700
    /// (the YaHei fallback has no other step) and the mono face never
    /// leaves 400 / 600. A role that picks up a stray MEDIUM turns red
    /// here instead of rendering two weights on one Chinese line.
    #[test]
    fn ui_roles_use_only_the_400_700_ladder() {
        for role in [
            TextRole::Title,
            TextRole::Heading,
            TextRole::Body,
            TextRole::Label,
            TextRole::LabelStrong,
            TextRole::LabelSm,
        ] {
            let style = style(role);
            assert_eq!(style.family, FONT_UI, "{role:?}");
            assert!(
                style.weight == FontWeight::NORMAL || style.weight == FontWeight::BOLD,
                "{role:?} must stay on the 400/700 ladder, found {}",
                style.weight
            );
        }
    }

    #[test]
    fn mono_roles_use_only_the_400_600_ladder() {
        for role in [
            TextRole::MetricXs,
            TextRole::MetricSm,
            TextRole::Metric,
            TextRole::Value,
        ] {
            let style = style(role);
            assert_eq!(style.family, FONT_MONO, "{role:?}");
            assert!(
                style.weight == FontWeight::NORMAL || style.weight == FontWeight::SEMIBOLD,
                "{role:?} must stay on the 400/600 ladder, found {}",
                style.weight
            );
        }
    }

    /// Every line box is at least the font size, and the Chinese-capable
    /// UI roles never drop below 12 px (the one 11 px exception is the
    /// tray binding row, `LabelSm`).
    #[test]
    fn role_line_boxes_contain_their_glyphs() {
        for role in [
            TextRole::Title,
            TextRole::Heading,
            TextRole::Body,
            TextRole::Label,
            TextRole::LabelStrong,
            TextRole::LabelSm,
            TextRole::MetricXs,
            TextRole::MetricSm,
            TextRole::Metric,
            TextRole::Value,
        ] {
            let style = style(role);
            assert!(style.line_height >= style.size, "{role:?}");
            if style.family == FONT_UI && role != TextRole::LabelSm {
                assert!(
                    style.size >= 12.,
                    "{role:?} is Chinese-capable and must stay ≥12px"
                );
            }
            if style.family == FONT_MONO {
                assert!(style.size >= 10., "{role:?} is the ASCII / digit floor");
            }
        }
    }
}
