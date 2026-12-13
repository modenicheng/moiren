# moiren-app

Crate guide. Repository top rules: [AGENTS.md](../../../AGENTS.md); development index: [../README.md](../README.md). Paths below are relative to the crate unless linked. For UI work, [FRONTEND.md](../../../FRONTEND.md) and [app-ui.md](../app-ui.md) are required reading.

## Role

The desktop application: application service (candidate graph, `EngineHost` driver, jobs, snapshots, persistence), gpui-kit UI, CLI entry (`main.rs`), i18n, and the offline demo. The documented flow is UI dispatches `AppRequest` → service validates/commits → engine host applies asynchronously → snapshots flow back. The UI never owns audio state or edits the graph directly.

## Layout

- `src/service/`: service runtime, control endpoint and native session driver, candidate/active graph, edits, parameters, preparation, exports, plugin service, managed driver/lifecycle, snapshots. Production code here does not import `crate::ui`; tests use `crate::ui::finish_service`, the only service→UI seam, to shut a runtime down.
- `src/service/media/` (`mod.rs`, `card.rs`, `import.rs`, `playback.rs`, `sequencer.rs`, `scan.rs`): media playlist domain — playlist/track/mode state, undoable media edits, the four-mode sequencer, per-node playback lines, and background import with scan caps and a one-shot summary.
- `src/service/managed/playback.rs`: one managed playback session per media node, attached to the running owner's media endpoint; folds worker state back into the playback lines and re-attaches across owner generations.
- `src/project/`: the persisted document (`model.rs`, `graph.rs`, `exports.rs`, `storage.rs`, `startup.rs`, `window.rs`, `meter.rs`), versioned loading/saving, and autosave storage. Keep persistence versioning and unknown/new-node handling explicit.
- `src/ui/`: `shell/` (window, tray, autosave, capture harness), `pages/{graph,mixer,matrix,devices,settings}/`, `widgets/`, `state/`, `theme/`, `monitoring/`. Pages are plain render functions (for example `page`, `mount`, `inspector`) that take `&StudioShell` plus the gpui window/context and return `AnyElement`, composing `div()` trees and `widgets/` helpers. Reusable interactive elements live in `widgets/` as `RenderOnce` + `#[derive(IntoElement)]` components. Colors, spacing, radii, and type go through `src/ui/theme/` tokens; icons are Tabler only.
- `src/project/graph.rs`: project topology and ordered port indices; Channel Splitter output indices correspond to input channels.
- `src/ui/pages/graph/media_card.rs` with `media_live.rs`, `media_drag.rs`, `media_drop.rs`, `media_scrollbar.rs`, and `playlist_menu.rs`, plus `node_inspector/media_controls.rs`: the canvas-drawn media playlist card and its inspector section — draw and hit testing share one set of layout constants, per-frame values (clock, hover, drag, drop highlight) stay in the hot layer, and the playlist chip menu lives beside the card.
- `src/i18n.rs`, `src/i18n_guards.rs`, `locales/zh-CN.yml`: localization runtime and guard tests.
- `src/console.rs`, `src/logging.rs`, `src/plugin_host/`, `src/system.rs`: console/IPC, logging, dedicated `moiren-plugin-ui` Win32 STA plugin GUI host (implementing `PluginLifecycleHost` with unowned dark wrapper `HWND`s, icon-only pin toggle strip, modal message guard, non-blocking `ReleaseAudio`, and debounced dirty state checkpoints), and OS helpers.
- `tests/` is one merged entry point (`tests/tests.rs`): the `architecture.rs` (CI metadata schema and tier DAG) and `generated_assets.rs` (pre-rendered branding drift) guards are modules of it alongside the `service*.rs`, `ui_acceptance.rs`, `ui_lifecycle.rs`, `i18n_ledger.rs`, `icons_ledger.rs`, `automatic_startup.rs`, `offline.rs` modules, so the suite links once; `examples/` has `ui_capture`, `vad_integration`, and `component_preview`.

## Contracts

- The candidate graph is the single routing truth; runtime facts come from engine observations. Show requested → accepted → applied truthfully, use Unknown/`—` instead of fake zeros, and never relabel candidate config as active.
- Startup discovery, Windows endpoint notifications, and five-second reconciliation of ASIO registrations and application audio sessions feed one single-flight catalog job. The service publishes the resulting snapshot to all device and source selectors.
- All user-facing strings go through `t!`; the key set in `locales/zh-CN.yml` is authoritative, and `tests/i18n_ledger.rs` plus `src/i18n_guards.rs` fail on drift. Keep `%{placeholder}` sets identical; audio abbreviations stay English. Service-side fault causes are catalog keys too: closed error enums map variant-by-variant in `src/service/fault_causes.rs` (payloads stay in the service log), and the same guards list those keys.
- Icon SVGs are ledgered in `assets/icons/manifest.json`; `tests/icons_ledger.rs` fails when an icon on disk has no entry, when a recorded sha256 (hashed CRLF→LF normalized) no longer matches, or when a version record breaks the top-level fallback rule. Hand-drawn icons carry a `note` instead of a hash.
- Tray/window/ICO branding and the plugin strip icons are pre-rendered by the standalone `tools/gen-icons` workspace (own `Cargo.lock`, resvg stays out of the root one) into the committed `assets/generated/`; `tests/generated_assets.rs` verifies the input, output and generator source hashes against `manifest.json`, requires every `.svg` file name the generator names to be a pinned input, flags stray files under the tree, and prints the regeneration command on drift. The build script only embeds the `.ico` on Windows; it never rasterizes.
- UI must not allocate, reclaim, or block on audio threads; graph/buffer/signal binding and retired-plan reclamation stay on the control side. Subscribe only to visible nodes and release subscriptions when hidden or off-screen.
- Structural edits debounce and rebuild atomically; a failed rebuild keeps the old graph running. Parameter edits should use the realtime parameter channel where possible.
- Settings → Plugins uses the service snapshot for scan scope, progress, and diagnostics. The shell mirrors accepted locations into application preferences and persists them through the shared serial writer, including when an import finishes with the main window closed. Scan, picker, and preference errors appear in Plugins. The Graph sidebar hosts a Studio One-style high-density categorized plugin browser (`Nodes | Plugins`, resizable width persisted in `ProjectLayout.library_width`, drag-and-drop & double-click insert/replace), while the Graph inspector exposes binding/preset/editor controls and keeps unavailable bindings recoverable. Binding or replacing a plugin, or adding a plugin node with an assignment from the node library, atomically syncs the node's ports to the resolved descriptor's bus layout within the same edit and undo step: wires landing on removed sidechain ports are disconnected inside that step, and a plugin the library cannot resolve records its assignment without touching the node's ports. Explicit project saves submit `FlushPluginStates`, and hide-to-tray/quit close open plugin editor windows via `CloseAllPluginEditors`.
- Project document port counts: `input_count_matches` in `src/project/graph.rs` lets Compressor / Gate / Limiter restore from documents that still declare a single input (written before their nodes gained a sidechain input, design 27) and requires an exact match for every other kind; the rejection text and field path are unchanged. `sidechain_inputs` records only ports a plugin's descriptor declared — the builtin sidechain port travels in the declared layout and is never written — so a restored legacy document re-saves with the current `input_count` and without `sidechain_inputs` (`tests/fixtures/legacy-dynamics-single-input.json`, cases in `src/project/tests.rs`).
- Tests that construct the shell directly must clear `shell.autosave.path` and `shell.preferences.path` (the shared harness does), otherwise a dirty test graph can overwrite the developer's real `%APPDATA%\Moiren` autosave (audit AS-2/AS-3). Prefer `test_shell`/`shell_with_state`, and never open a real audio device in tests.
- Where new tests go: a page-level `tests.rs` keeps only that page's existing inline clusters; a new themed test group gets its own submodule file under `tests/<theme>.rs` beside it (precedent: the graph page's `tests/plugins.rs`), and is not appended flat into the page-level `tests.rs`.
- A test module that uses the plain `#[test]` must not `use super::*` when its parent holds the gpui-kit prelude through a glob (`use gpui_kit::*` itself, or `use super::*` up to `ui/pages/mod.rs`, which re-exports `gpui_kit::*`): under that glob the bare attribute resolves to gpui's `test` proc macro, which expands into itself until the build reports `recursion limit reached while expanding #[test]` at the attribute. Import the unit under test by name (`use super::{…}`), as the existing plain-test modules do; `#[gpui_kit::test]` is unaffected.
- UI composition: page-level rendering stays free functions in `pages/` following the existing `page`/`mount`/`inspector` shape (read `shell.state`, compose `div()` trees, call `widgets/` helpers); only `widgets/` elements implement `RenderOnce`, so do not introduce page-level components. Add a `RenderOnce`/`#[derive(IntoElement)]` widget only when the element has its own props and is reused across pages, and keep its styling on theme tokens.
- Windows-only UI pieces (tray, window chrome, `gpui-test` headless acceptance) are gated; the Ubuntu CI job runs the portable app tests plus the device-free VAD integration example, while Windows adds the headless UI acceptance.

## Verification

```sh
cargo test --locked -p moiren-app
cargo test --locked -p moiren-app --features gpui-test          # headless UI acceptance (Windows)
cargo clippy --locked -p moiren-app --all-targets --features ui-profiler -- -D warnings
cargo run --locked -p moiren-app --features gpui-test --example ui_capture
cargo run --locked -p moiren-app --features component-gallery --example component_preview
```

`ui_capture` renders the real shell at 1440×900 and 1024×720 into `docs/designs/screenshots/application/` (or the directory passed as the first argument); attach UI screenshots to PRs. Its page shots are byte-identical across same-commit recaptures, provided the pointer stays off the capture window (it is a real window, and a hover opens the status popups into the shots):

- Before each page shot the harness waits for the window to come to rest — panel springs and animations settled, no request pending at the service, identical consecutive probe frames — instead of a fixed sleep; a window that is not at rest within 5 s fails the run.
- The status-panel shots (`MOIREN_CAPTURE_STATUS`) are the exception: they keep fixed waits (250 ms, 1.4 s for the performance panel) because the panel fade-in and the performance sampler's two process tables a second apart are time-based inputs, and their readings are live.
- The device catalog is the harness's fixed fixture (`CaptureCatalog`: generic endpoints, ASIO drivers and applications, none of them opened) rather than the machine's live one, so shots do not track which devices are plugged in or which desktop apps hold an audio session.
- The meter-trace run (`MOIREN_CAPTURE_METERS`) is live by design. Its mixer-state shots (`MOIREN_CAPTURE_STATES`) wait only for the service to go idle, since the levels never rest.

`--features vad-integration-probe` with `--example vad_integration` exercises the VAD service integration. See [verification.md](../verification.md) for the full gate.

## Docs

- [FRONTEND.md](../../../FRONTEND.md) (UI rules), [crate README](../../../crates/moiren-app/README.md) (behavior, windows/tray, offline app), [TODO](../../TODO.md) (current queue).
- Design records: `docs/designs/07-app-ui-design-system.md`, `11-unified-topology-views-evaluation.md`, `13-application-frontend-integration.md`, `17-two-tier-ui-components.md`, `18-node-cards-and-wiring.md`, `20-ui-restructure.md`, `21-ui-conventions.md`, `22-fader-feel-async-interaction.md`, `23-devices-page-role.md`.
- Engineering rules: [app-ui.md](../app-ui.md), [architecture.md](../architecture.md).
