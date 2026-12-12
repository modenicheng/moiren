//! Locale-pinned translation helper for app tests. The catalog moved to
//! moiren-i18n, whose own test surface cannot expose `pub(crate)` items back
//! into this crate, so the test-only `zh` helper lives here: it renders `key`
//! under Simplified Chinese no matter which locale parallel UI tests set
//! globally. Keys are the English source strings; the ledger guards in
//! `i18n_guards` keep every literal key resolvable in the shipped catalog.

pub(crate) fn zh(key: &str) -> String {
    moiren_i18n::t!(key, locale = moiren_i18n::SIMPLIFIED_CHINESE).into_owned()
}
