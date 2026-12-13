# moiren-i18n

Crate guide. Repository top rules: [AGENTS.md](../../../AGENTS.md); development index: [../README.md](../README.md). Paths below are relative to the crate unless linked.

## Role

The single embedded locale catalog for the whole workspace plus the shared
translation entry point. Keys are the English source strings; the compiled
catalog translates them at render time. This crate owns the catalog, the
`UiLanguage` list, and the workspace-wide `t!` macro — do not embed a second
catalog anywhere.

## Layout

- `locales/zh-CN.yml`: the single catalog, single-file multi-locale format
  (`_version: 2`, one `en` + one `zh-CN` line per key). This file is the
  authoritative key set for every caller.
- `src/lib.rs`: the `i18n!` invocation (`fallback = "en"`), the `t!` wrapper
  macro, and the consumer contract documented in its header.
- `src/language.rs`: `UiLanguage` (serde names `en` / `zh-CN` are a
  cross-crate persistence format contract — never change them), `apply`,
  `current`, and the inline behavior tests.
- `tests/tests.rs`: consumer-side contract tests (both locales resolve,
  fallback returns the key itself).
- `build.rs`: the `rerun-if-changed=locales` trigger the rust-i18n macro
  does not emit itself.

## Invariants

- **One catalog.** Every `t!` caller routes through this crate's backend:
  the macro expansion resolves `crate::_rust_i18n_try_translate` in the
  calling crate, so each consumer crate root (and the merged integration
  test binary, when it calls `t!`) carries the one-line
  `#[doc(hidden)] use moiren_i18n::_rust_i18n_try_translate;` shim, and
  every consumer keeps a direct `rust-i18n` dependency because the expansion
  resolves `rust_i18n::` paths locally. A missing shim is a compile error,
  not silent drift.
- Locale state is process-global and shared with gpui-component's
  translation backend; it is only read on the UI thread.
- `UiLanguage`'s serde names are persisted in preferences — they are a
  format contract, not an implementation detail.
- The catalog is pinned by the app's guards: `crates/moiren-app/src/i18n_guards.rs`
  and `crates/moiren-app/tests/i18n_ledger.rs` read this crate's
  `locales/zh-CN.yml` and fail on key or placeholder drift.

## Verification

```sh
cargo test --locked -p moiren-i18n
cargo fmt --all -- --check
```

CI maps the crate through its `[package.metadata.moiren.ci]` (tier 15,
with the other leaves below engine; portable, no Miri —
`#![forbid(unsafe_code)]` proves safety at compile time).

## Docs

- [app-ui.md](../app-ui.md) for the i18n usage rules (`t!` everywhere,
  abbreviations stay English, dynamic keys are ledgered exceptions).
- The [crate README](../../../crates/foundation/moiren-i18n/README.md) is a
  short pointer to this guide.
