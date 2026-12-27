# moiren-ui-kit

[Crate index](README.md) · [README](../../../crates/desktop/moiren-ui-kit/README.md) · [UI rules](../../../FRONTEND.md)

## Role and layout

Shared GPUI building blocks for the Windows desktop. Paths are relative to the crate.

- `src/theme.rs` and `src/theme/controls.rs`: semantic tokens, typography, density and control metrics; `src/theme/text.rs` holds the text roles (`TextRole`, `TextStyle`, `RoleText::text_role` — Inter 400 / 700, Cascadia Mono 400 / 600).
- `src/widgets/`: action buttons, navigation, segmented controls, faders, popover placement and dismissal, overlay scrollbars and scroll gestures. `src/widgets/layout.rs` holds the pure-visual layout primitives (`Rail`, `ReadingColumn`, `CardShell`, `SectionTitle`, `PropertyRow`, `PopoverSurface`) and the `status_item_skin` skin function: `IntoElement` + `Styled`, zero callbacks, zero `ScrollHandle`, never a cache root. `ActionIcon` maps variants to paths; [moiren-app](moiren-app.md) embeds the assets and registers fonts.
- `src/actions.rs`: `Quit`, `Undo` and `Redo` declarations, not their handlers. `src/scroll_policy.rs` classifies canvas gestures; `src/shared_frame.rs` shares cached geometry with the hot layer. `src/observe.rs` supplies the test observation hook.

## Contracts

- Direct dependencies are limited to `gpui-kit`, `moiren-i18n` and `rust-i18n`. Keep `#![forbid(unsafe_code)]` and the [shared translation shim](moiren-i18n.md#invariants).
- Callbacks request changes; the caller supplies selection and runtime state. Pages, shell, service projections, meters and rotary controls stay in the app.
- The app forwards `gpui-test` (observation and headless control tests) and `component-gallery` (exposes `widgets::SampleState`). The preview example stays in the app.

## Verification

Windows tier 55. `features-test` is `gpui-test`; `features-lint` is `gpui-test,component-gallery`. Run the [kit gates](../verification.md#功能门控与独立-harness) separately from app acceptance to cover the widget tests and the public popover placement contract in `tests/tests.rs`.
