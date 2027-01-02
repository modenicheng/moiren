//! Shared native controls. The application provides the icon asset source.

mod action_icon;
mod action_style;
pub mod actions;
pub mod anchored_popover;
pub mod fader;
pub mod layout;
pub mod navigation;
pub mod occluding_page;
pub mod overlay_scrollbar;
pub mod scroll_physics;
pub mod scroll_step;
pub mod segmented;
pub mod smooth_scroll;

pub use action_icon::ActionIcon;
pub use layout::{
    ButtonGroupFrame, CardPad, CardShell, FaultBadge, NoticeBlock, NoticeTone, PopoverKind,
    PopoverOverflow, PopoverSurface, PropertyRow, PropertyValue, ReadingColumn, RoutingTag,
    SectionLevel, SectionTitle, status_item_skin,
};

/// Standard search and editing field. Inline numeric editors own their
/// underline-only layout instead of using this framed appearance.
pub fn text_input(
    state: &gpui_kit::Entity<gpui_kit::component::input::InputState>,
) -> gpui_kit::component::input::Input {
    use crate::theme;
    use gpui_kit::Styled;
    gpui_kit::component::input::Input::new(state)
        .bg(theme::surface::RAISED)
        .text_color(theme::fg::PRIMARY)
        .border_color(theme::border::DEFAULT)
}

#[cfg(feature = "component-gallery")]
pub use action_style::SampleState;

#[cfg(all(test, feature = "gpui-test"))]
mod action_tests;
#[cfg(all(test, feature = "gpui-test"))]
mod segmented_tests;
