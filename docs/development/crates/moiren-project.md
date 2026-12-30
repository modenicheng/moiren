# moiren-project

Crate guide. Repository top rules: [AGENTS.md](../../../AGENTS.md); development index: [../README.md](../README.md). Paths below are relative to the crate unless linked.

## Role

Portable persistence for Moiren: the versioned project document and
application preferences, their migration and validation, the atomic on-disk
storage, the startup document assembly, and the diagnostics log path
convention. Pure values in and out — loading or saving never starts audio,
opens a device, or touches the service runtime.

## Layout

- `src/model.rs`: `ProjectDocument`, `SessionDocument`, `SourceDocument`,
  `ProjectLayout`, `AppPreferences` and their validation/migration.
- `src/graph.rs`: `GraphDocument` and the document-local id remapping
  (`to_graph` / `restore` / `from_parts`); `input_count_matches` lets the
  builtin dynamics kinds restore from pre-sidechain documents.
- `src/exports.rs`: `ExportDocument` and the export-side restore; the
  runtime assembly (revisions, plugin library) stays on the caller's side —
  `restore_graph` returns the pure `(LogicalGraph, Vec<GraphNodeState>,
  Vec<ExportIntent>)` triple.
- `src/storage.rs`: `PersistenceError`, atomic replace-on-save
  (`write_json` / `read_json` / `write_plugin_cache`), the user-owned
  configuration directory resolution, and the preferences/autosave paths.
  `preferences_path()` is the single directory fact source.
- `src/startup.rs`: `StartupDocuments` (autosave outranks last project) and
  `DesktopPreferences` (write paths withheld for unreadable files).
- `src/meter.rs`, `src/window.rs`: meter display preferences and the saved
  window geometry/workspace.
- `src/logging.rs`: the flexi_logger wrapper; the log file lives in
  `logs/` beside the preferences directory (`log_path` after
  `initialize`).
- `tests/fixtures/legacy-dynamics-single-input.json`: byte-exact
  pre-sidechain document shared with the service's runtime persistence tests.
- Behavior tests live in `src/tests.rs` (pure-document cases) and
  `src/v2_tests.rs` (version migration); `tests/tests.rs` holds public
  preference migration contracts (for example, a partial
  `MeterDisplayPreferences` document defaults only the missing field); the
  cases that need the live service runtime live in `moiren-service`'s
  `service::persist_tests`.

## Invariants

- Document and preference versions are explicit; unknown fields are
  rejected (`deny_unknown_fields`) and legacy fields are dropped on resave,
  never silently reinterpreted. A migration must state what it drops.
- Project version 3 writes plugin presets as base64 strings. Version 1 and 2
  documents may carry the legacy byte-array form; migration to v3 keeps the
  decoded bytes and drops nothing. `ProjectDocument::migrate` advances both
  older versions to the current marker after validation of their retained
  invariants.
- Restoring a document never manufactures runtime state: no plugin library,
  no revisions, no prepared plans. Callers decompose the service snapshot
  into pure parts (`from_parts`) and assemble runtime types themselves.
- Saves are atomic: write to a unique temporary file, sync, rename; a
  failure leaves the previous file intact and cleans the temporary.
- `WindowState` / `AppPreferences` validation bounds are user-facing
  contracts; changing one is a document-format change with a version.
- The path conventions (preferences directory → `logs/moiren.log`,
  autosave beside preferences) resolve without a display or audio device so
  headless environments can validate them.

## Verification

```sh
cargo test --locked -p moiren-project
cargo fmt --all -- --check
```

CI maps the crate through its `[package.metadata.moiren.ci]` (tier 46,
portable, no Miri — `#![forbid(unsafe_code)]` proves safety at compile
time).

## Docs

- [moiren-app-model.md](moiren-app-model.md) for the value types these
  documents serialize, and [moiren-service.md](moiren-service.md) for the service
  that drives them at startup and on save.
- The [crate README](../../../crates/app/moiren-project/README.md)
  is a short pointer to this guide.
