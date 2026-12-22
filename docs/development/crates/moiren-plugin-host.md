# moiren-plugin-host

Crate guide. Repository top rules: [AGENTS.md](../../../AGENTS.md); development index: [../README.md](../README.md). Paths below are relative to the crate unless linked.

## Role

The dedicated host for split plugin UI lifecycles: it implements
`moiren_engine::host::PluginLifecycleHost` over one Win32 STA thread
(`moiren-plugin-ui`, registered as `ThreadClass::Plugin`) that owns the
native plugin editor windows. Plugin instantiation, editor open/close and
state flushes are requested through a channel from any thread; nothing in
this crate runs on an audio thread, and audio-half release is enqueued
without blocking so engine RT retirement never waits on STA UI work.

The crate is portable in shape: Windows builds the real backend, every
other target builds the stub, which answers that the native plugin UI host
is unsupported.

## Layout

- `src/lib.rs`: the safe interface — `PluginUiHost` (the
  `PluginLifecycleHost` impl), `PluginLiveStatus`, the `UiCommand`
  vocabulary, and `HostedPluginAudio`, whose `Drop` hands the audio half
  back to the host thread.
- `src/win/`: the Win32 backend directory module. All `unsafe` FFI in the
  crate lives here, split by responsibility: `mod.rs` (STA thread, the
  message-only command window, the unowned dark wrapper and container
  `HWND`s, the modal message guard, the debounced dirty-state checkpoints),
  `editor_window.rs` (hosting a plugin editor's native view) and
  `caption_strip.rs` (the three-button icon caption strip for pin,
  maximize/restore and close, and its GDI colors).
  Every `unsafe` block carries a `SAFETY:` proof of the invariant it relies
  on; the `GWLP_USERDATA` ownership protocol is written at the window-state
  definitions and the three wndprocs.
- `src/icons.rs`: the strip's pre-rendered Tabler icons
  (`assets/generated/plugin-host/` at the repository root, produced by
  `tools/gen-icons`; 16/24/32 px RGBA embedded with `include_bytes!`) and
  their premultiplied-BGRA tinting for a Win32 `AlphaBlend` blit.
- `src/stub.rs`: the non-Windows backend.
- `tests/tests.rs`: portable shutdown contract shared by the real host and
  the non-Windows stub.
- `STRIP_THEME_MIRRORS`: the strip's GDI colors that mirror desktop theme
  tokens, published for the drift guard described below.

## Invariants

- Unsafe Win32 FFI stays inside `win/`. The crate root denies unsafe,
  `win` opts in locally, and `icons` and `stub` forbid it.
- The strip renders through GDI and cannot consume `moiren-ui-kit`'s
  `Hsla` tokens, so three of them (`SURFACE`, `BORDER`, `TEXT`) are
  hand-copied into `COLORREF` constants. The live cross-check lives in the
  app (`moiren_app::ui::theme`), the only place that sees the tokens and
  their copies: a theme change turns that test red, and the fix is to
  re-sync `BG_COLOR`, `DIVIDER_COLOR` and `ICON_HOVER_COLOR` here.
- The crate depends only on `moiren-core`, `moiren-engine`,
  `moiren-plugins` and `moiren-threads` (plus the `windows` crate on
  Windows). It must not depend on the service, the project document layer or
  any UI crate.

## Verification

```sh
cargo test --locked -p moiren-plugin-host
cargo fmt --all -- --check
```

CI maps the crate through its `[package.metadata.moiren.ci]` (tier 48,
portable, no Miri suite: the only unsafe is Windows-only and compiles out
of the Linux builds Miri runs on). The Linux lane therefore exercises the
stub backend and the host's channel protocol; the Windows backend is
covered on the Windows lanes. Opening a real plugin editor window and
exercising its pin, maximize/restore and close buttons remains a manual
hardware check for the user.

## Docs

- [moiren-service](moiren-service.md) constructs the host; [moiren-ui-kit](moiren-ui-kit.md) owns the tokens that [moiren-app](moiren-app.md) checks against the strip.
- The [crate README](../../../crates/desktop/moiren-plugin-host/README.md)
  is a short pointer to this guide.
