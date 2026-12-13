//! Shared GPUI controls, theme tokens and interaction helpers.
#![forbid(unsafe_code)]

// The shared `t!` macro resolves its translation backend at the caller's root.
#[doc(hidden)]
use moiren_i18n::_rust_i18n_try_translate;

pub mod actions;
pub mod observe;
pub mod scroll_policy;
pub mod shared_frame;
pub mod theme;
pub mod widgets;
