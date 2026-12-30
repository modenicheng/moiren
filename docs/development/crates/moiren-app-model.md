# moiren-app-model

Crate guide. Repository top rules: [AGENTS.md](../../../AGENTS.md); development index: [../README.md](../README.md). Paths below are relative to the crate unless linked.

## Role

The pure value domain the application service, the project document layer
and the UI share: session and plugin-scan intent, export intent, saved
latency and recording preferences, candidate node state with its single
validation source, playlist content, and the discrete card projections.
Everything here is owned data with plain validation — no GPUI, no Win32, no
service runtime handles — so persistence and presentation depend on it in
one direction while the service keeps the runtime.

Do not move runtime state into this crate: a type belongs here only when it
can be constructed, compared, validated and (de)serialized without a live
service, driver, or engine host.

## Layout

- `src/model.rs`: `InputSelection`, `SessionSpec`, `PluginScanConfig`,
  `DispatchError` and the `valid_gain_pan` / `valid_plugin_path` helpers.
- `src/latency.rs`: `AudioLatencyProfile` (serde names are the persisted
  form).
- `src/exports.rs`: `ExportDirection`, `ExportIntent`,
  `ExportAuthorization`, `MAX_EXPORTS` and their validators.
- `src/recording.rs`: `RecordingFormat`, `RecordingPhase`, `RecordingCard`.
- `src/builtin.rs`, `src/compressor.rs`, `src/mixer.rs`: the persisted
  builtin/compressor/strip state and their `validate`/`valid`/`config`
  lowerings (`BuiltinState::node_config`, `MixerState::config` are consumed
  by the service's preparation across the crate edge).
- `src/media.rs`: `MediaState`, `Playlist`, `Track`, `PlayMode`, the
  reversible `MediaEdit` vocabulary, the capacity constants and validators.
- `src/analysis.rs`, `src/card.rs`: `TrackAnalysis`, `CoverPixels` and the
  discrete `MediaCard` projection.
- `src/graph.rs`: `GraphNodeState`, `GraphFault`, `GraphSubject`,
  `NODE_TINT_COUNT`, and `validate_node_state` — the single admission source
  every layer (candidate edits, session preparation, project documents)
  routes through. `MIXER_INVALID` / `MONO_SWAP_ONLY_BALANCE` are validator
  messages that double as fault-cause catalog keys; both strings stay
  ledgered in the app's i18n guards.
- `src/plugins.rs`: `PluginAssignment`, the project-stable half of a plugin
  binding.

## Invariants

- `validate_node_state` is the only place node-state domains are stated.
  Callers add field-path context for error reporting; they never restate
  rules or messages.
- Serde shapes of the persisted enums (`AudioLatencyProfile`,
  `PlayMode`, `BuiltinState`'s tag form, `MixerState`'s default-catch-all,
  `PluginAssignment`'s optional preset fields) are document-format
  contracts — changing them is a migration, not a refactor.
  `PluginAssignment::preset` writes a standard base64 string at project
  version 3 and later, and still reads the legacy JSON byte array so v1/v2
  documents migrate without losing preset bytes; any further shape change
  needs the same explicit versioned migration.
- Behavior tests live inline beside their types (`#[cfg(test)] mod tests`);
  the merged `tests/tests.rs` entry holds cross-module snapshot contracts,
  such as a replaced `TrackAnalysis` invalidating snapshot equality even when
  the replacement has byte-identical peaks (equality is by analysis id).

## Verification

```sh
cargo test --locked -p moiren-app-model
cargo fmt --all -- --check
```

CI maps the crate through its `[package.metadata.moiren.ci]` (tier 44,
portable, no Miri — `#![forbid(unsafe_code)]` proves safety at compile
time); `tests/architecture.rs` in the app asserts the tier DAG over the
real manifest edges.

## Docs

- [moiren-project.md](moiren-project.md) for the document formats that
  serialize these values, and [moiren-service.md](moiren-service.md) for the service
  that owns the runtime side.
- The [crate README](../../../crates/app/moiren-app-model/README.md)
  is a short pointer to this guide.
