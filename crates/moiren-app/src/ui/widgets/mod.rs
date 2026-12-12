//! Shared native components and status text helpers.

pub mod action_assets;
pub(super) mod action_style;
pub mod actions;
pub mod anchored_popover;
pub mod fader;
pub mod meters;
pub mod navigation;
pub mod occluding_page;
pub mod overlay_scrollbar;
pub(crate) mod rotary;
pub mod scroll_step;
pub mod segmented;

#[cfg(all(test, feature = "gpui-test"))]
mod action_tests;
#[cfg(all(test, feature = "gpui-test"))]
mod segmented_tests;
