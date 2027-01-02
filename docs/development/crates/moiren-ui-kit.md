# moiren-ui-kit

[Crate index](README.md) · [README](../../../crates/desktop/moiren-ui-kit/README.md) · [UI rules](../../../FRONTEND.md)

## Role and layout

Shared GPUI building blocks for the Windows desktop. Paths are relative to the crate.

- `src/theme.rs` and `src/theme/controls.rs`: semantic tokens, typography and control metrics. The semantic color modules are `surface`, `fg`, `border`, `accent`, `status`, `state`, `signal`, `node` and `chip`, plus the independent `meter` palette; the legacy flat names stay as aliases. `state::{PENDING, UNAVAILABLE, PROTOTYPE}` names lifecycle tones, and `chip::{NEUTRAL, SELECTED, ACCENT, WARNING, DANGER, SIDECHAIN}` (plus the `ChipTone { bg, fg }` pair) names read-only chip fills and inks. `src/theme/text.rs` holds the text roles (`TextRole`, `TextStyle`, `RoleText::text_role` — Inter 400 / 700, Cascadia Mono 400 / 600). `theme::blend_opaque(fg, bg, alpha)` returns the opaque composite; `theme::contrasting_inks(bg)` picks primary/secondary ink and guarantees AA only for the tested node tints and dark panel surfaces.
- `src/widgets/`: action buttons, navigation, segmented controls, faders, popover placement and dismissal, overlay scrollbars and scroll gestures. `SideRail`/`RailNavItem` (`navigation.rs`) are the shared Settings/Devices left navigation container and focusable row; `linear_slider` (`fader.rs`) is the 0–1 horizontal slider whose `None` reading ignores wheel travel; `SegmentedControl::{fill, wrap, columns, quiet}` and `Segment` (`segmented.rs`) configure the connected exclusive-choice group; `PopoverSurface::menu_metrics()` (`layout.rs`) returns the menu's default `(padding, gap)`. `src/widgets/layout.rs` holds the pure-visual layout primitives (`ReadingColumn`, `CardShell`, `SectionTitle`, `PropertyRow`, `PopoverSurface`, `FaultBadge`, `RoutingTag`, `NoticeBlock`, `ButtonGroupFrame`) and the `status_item_skin` skin function: `IntoElement` + `Styled`, zero callbacks, zero `ScrollHandle`, never a cache root. `FaultBadge` is the 14 px danger disc; `RoutingTag` is the 14 px read-only `MetricXs` chip taking a `theme::chip::ChipTone` (default `chip::NEUTRAL`); `NoticeBlock` takes `NoticeTone::{Warning, Danger, Info}` or `.colors(bg, fg)` with optional `.title`, `.body` and child slots; `ButtonGroupFrame` is the square, 1 px bordered child slot for `ActionButton::group_cell()` rows. These four slots bind no event, tooltip, focus handle or state. `ActionIcon` maps variants to paths; [moiren-app](moiren-app.md) embeds the assets and registers fonts.
- `src/actions.rs`: `Quit`, `Undo` and `Redo` declarations, not their handlers. `src/scroll_policy.rs` classifies canvas gestures; `src/shared_frame.rs` shares cached geometry with the hot layer. `src/observe.rs` supplies the test observation hook.

## Contracts

- Direct dependencies are limited to `gpui-kit`, `moiren-i18n` and `rust-i18n`. Keep `#![forbid(unsafe_code)]` and the [shared translation shim](moiren-i18n.md#invariants).
- Callbacks request changes; the caller supplies selection and runtime state. Pages, shell, service projections, meters and rotary controls stay in the app.
- Action component builders are additive and optional: `ActionButton::selected`, `WorkspaceTab::{selected, disabled}`, `WindowControlButton::disabled`; `IconButton`, `ToggleIconButton`, `WorkspaceTab` and `WindowControlButton` have `.tooltip(...)`; `ToggleIconButton::size(ControlSize)` defaults to `ControlSize::Medium` (the 32 px target). `choice`/`quiet_choice`, `active`/`enabled` and all callback signatures stay unchanged, as do the legacy flat color aliases.
- The app forwards `gpui-test` (observation and headless control tests) and `component-gallery` (exposes `widgets::SampleState`). The preview example stays in the app.

## Verification

Windows tier 55. `features-test` is `gpui-test`; `features-lint` is `gpui-test,component-gallery`. Run the [kit gates](../verification.md#功能门控与独立-harness) separately from app acceptance to cover the widget tests and the public popover placement contract in `tests/tests.rs`.
