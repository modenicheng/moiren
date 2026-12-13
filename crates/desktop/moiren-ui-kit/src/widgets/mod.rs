//! Shared native controls. The application provides the icon asset source.

mod action_icon;
mod action_style;
pub mod actions;
pub mod anchored_popover;
pub mod fader;
pub mod navigation;
pub mod occluding_page;
pub mod overlay_scrollbar;
pub mod scroll_step;
pub mod segmented;

pub use action_icon::ActionIcon;
#[cfg(feature = "component-gallery")]
pub use action_style::SampleState;

#[cfg(all(test, feature = "gpui-test"))]
mod action_tests;
#[cfg(all(test, feature = "gpui-test"))]
mod segmented_tests;
