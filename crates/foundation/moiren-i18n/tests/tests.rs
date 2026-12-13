//! Contract tests for the shared localization crate: both shipped locales
//! resolve, and an unknown key falls back to the key itself (the English
//! source string) instead of failing. These run against the single embedded
//! catalog so a broken `locales/zh-CN.yml` fails here, in the owning crate.
//!
//! This target is its own crate: like every `t!` consumer it needs the
//! crate-root shim that routes the macro expansion to the catalog backend
//! generated in the library's crate root (see moiren-i18n's lib.rs header).
#[doc(hidden)]
use moiren_i18n::_rust_i18n_try_translate;

use moiren_i18n::{ENGLISH, SIMPLIFIED_CHINESE};

#[test]
fn known_keys_translate_in_both_locales() {
    assert_eq!(
        moiren_i18n::t!("Settings", locale = SIMPLIFIED_CHINESE),
        "设置"
    );
    assert_eq!(moiren_i18n::t!("Settings", locale = ENGLISH), "Settings");
}

#[test]
fn named_parameters_interpolate_per_locale() {
    assert_eq!(
        moiren_i18n::t!(
            "%{name} · out %{source_port} → %{target} · in %{port}",
            locale = SIMPLIFIED_CHINESE,
            name = "Mic",
            source_port = 1,
            target = "Bus",
            port = 2
        ),
        "Mic · 输出 1 → Bus · 输入 2"
    );
}

#[test]
fn untranslated_source_text_falls_back_to_the_key_itself() {
    assert_eq!(
        moiren_i18n::t!("moiren-i18n fallback probe", locale = SIMPLIFIED_CHINESE),
        "moiren-i18n fallback probe"
    );
    assert_eq!(
        moiren_i18n::t!("moiren-i18n fallback probe", locale = ENGLISH),
        "moiren-i18n fallback probe"
    );
}

#[test]
fn explicit_locale_lookup_preserves_the_current_ui_language() {
    let before = moiren_i18n::current();
    for language in moiren_i18n::UiLanguage::ALL {
        let label = moiren_i18n::t!("Settings", locale = language.code());
        assert_eq!(
            label,
            if language.code() == ENGLISH {
                "Settings"
            } else {
                "设置"
            }
        );
        assert_eq!(moiren_i18n::current(), before);
    }
}
