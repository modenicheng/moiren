//! Consumer-side contract tests for the shared `moiren_i18n::t!` macro: the
//! five supported call shapes must resolve through the app's shim into the
//! single embedded catalog, and the process-global locale switch must be
//! observable through `moiren_i18n::current`. A failure here means the
//! shim/dependency contract in the app crate root broke, not the catalog
//! itself (that side is covered by moiren-i18n's own tests).

use moiren_app::i18n::{self, ENGLISH, SIMPLIFIED_CHINESE, UiLanguage};

#[test]
fn t_resolves_without_arguments() {
    assert_eq!(i18n::t!("Settings", locale = ENGLISH), "Settings");
}

#[test]
fn t_resolves_named_parameters() {
    assert_eq!(
        i18n::t!(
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
fn t_resolves_explicit_locales() {
    assert_eq!(
        i18n::t!("Peak hold", locale = SIMPLIFIED_CHINESE),
        "峰值保持"
    );
    assert_eq!(i18n::t!("Peak hold", locale = ENGLISH), "Peak hold");
}

#[test]
fn t_resolves_locale_and_named_parameters_together() {
    assert_eq!(
        i18n::t!(
            "Manage inputs (%{used} of %{max})",
            locale = SIMPLIFIED_CHINESE,
            used = 2,
            max = 8
        ),
        "管理输入（已用 2 / 8）"
    );
}

#[test]
fn t_resolves_dynamic_keys() {
    // Dynamic keys come from persisted text (fault causes are catalog keys);
    // the expansion must accept a non-literal key expression.
    let key = "Settings";
    assert_eq!(i18n::t!(&key, locale = SIMPLIFIED_CHINESE), "设置");
}

#[test]
fn apply_switches_the_process_global_locale() {
    // One embedded catalog serves every t! caller, so `apply` must move the
    // same locale state `current` reads; a second catalog instance would
    // fork that state and freeze the UI language.
    i18n::apply(UiLanguage::SimplifiedChinese);
    assert_eq!(i18n::current(), UiLanguage::SimplifiedChinese);
    i18n::apply(UiLanguage::English);
    assert_eq!(i18n::current(), UiLanguage::English);
    // Leave the process-global locale on the default for the other tests.
    i18n::apply(UiLanguage::default());
}
