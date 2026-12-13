//! Shared user-interface localization for Moiren. Keys are the English
//! source strings; the compiled locale catalogs translate them at render
//! time. Locale state is process-global (shared with gpui-component's
//! translation backend) and only ever read on the UI thread, so switching
//! costs one atomic store plus an explicit repaint request.
//!
//! Cross-crate contract: every crate that calls [`t!`] must
//!
//! 1. depend on `rust-i18n` directly, because the macro expansion resolves
//!    `rust_i18n::` paths in the calling crate, and
//! 2. put `#[doc(hidden)] use moiren_i18n::_rust_i18n_try_translate;` in its
//!    crate root, because the expansion looks the catalog backend up through
//!    `crate::_rust_i18n_try_translate`. This crate owns the only embedded
//!    catalog, so translations stay in one place across the workspace.
#![forbid(unsafe_code)]

pub use rust_i18n;

pub mod language;
pub use language::{ENGLISH, SIMPLIFIED_CHINESE, UiLanguage, apply, current};

// Locale catalogs are embedded at compile time; keys are the English source
// strings. See `language` for the language list and runtime switching.
rust_i18n::i18n!("locales", fallback = "en");

/// Translate a catalog key in the calling crate's context. The expansion
/// routes through this crate's embedded catalog by way of the caller's
/// `_rust_i18n_try_translate` shim, so `t!` keeps one translation table
/// across the workspace instead of one per crate. Minification stays off so
/// literal keys are never rewritten to hashes.
#[macro_export]
macro_rules! t {
    ($($all:tt)*) => { rust_i18n::_tr!($($all)*, _minify_key = false) };
}
