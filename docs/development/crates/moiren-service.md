# moiren-service

[Crate index](README.md) · [README](../../../crates/app/moiren-service/README.md)

## Ownership

- `src/service/graph/` and `context.rs` own candidate graph edits and session preparation. Validate shared values through [moiren-app-model](moiren-app-model.md); load and save documents through [moiren-project](moiren-project.md). The service assembles runtime bindings, not the document layer.
- `ServiceGraph::default()` is the two-node `Source → Sink` graph. The Sink strip's mixer gain starts at `0.0`, so startup paths that never call `configure_session` (ASIO, no usable default endpoints) still start muted. `configure_session` writes the session gain and pan onto the primary Sink strip when the graph has no explicit Gain/Pan nodes.
- `runtime.rs`, `jobs.rs` and `mailbox.rs` drive bounded rounds, background work and shutdown. `managed/` reconciles `EngineHost` observations and controls owner lifetimes. A request is not evidence that a plan was applied. Publish observed facts through `publish.rs` and `signals.rs`.
- `media/` owns the playlist control-side domain wiring: import scanning and orchestration glue (`import.rs`, `scan.rs`, with `managed/imports.rs` running scans off the service thread), play-mode sequencing (`sequencer.rs`), per-node playback line state and transport bookkeeping (`playback.rs`, `card.rs`), and the bounded in-memory analysis cache with embedded-cover decoding (`analysis.rs`, fed by `managed/analysis.rs` jobs). Audio playback, decoding, resampling, channel mixing, track-analysis readers and the playback session worker live in [`moiren-media`](moiren-media.md); recording format sinks and the recording worker session live in [`moiren-recorder`](moiren-recorder.md); the engine keeps only the realtime queue endpoints. `managed/playback.rs` attaches each `moiren_media::PlaybackSession` to its running owner and reattaches after replacement, and `managed/recordings.rs` orchestrates `moiren_recorder` sessions. The persisted playlist values, `MediaEdit` vocabulary, validators and discrete card projections live in the model crate.
- `src/scanner.rs` selects the subprocess invocation. The executable registers itself before requesting a scan. Plugin discovery and cache maintenance are control-side work, not part of the audio callback.
- `fault_causes.rs` contains catalog keys, not localized messages. The desktop translates at paint time and runs the cross-crate ledger. Never depend on GPUI or the app, even in tests.

## Platform and safety

`moiren-windows-sessions` provides the portable session row models and move results; `moiren-windows-audio` owns the COM session worker, and `moiren-plugin-host` provides status and a non-Windows stub. They are portable dependencies. Native startup, session discovery, Win32 calls and the `windows` dependency remain Windows-only. The two unsafe calls obtain local time and free disk space in `recording.rs` and `recording/space.rs`. Safe sibling modules forbid unsafe code. Prepare and retire plans off the audio thread.

## Verification

- CI runs `cargo nextest run --locked -p moiren-service --features vad-integration-probe` on Linux and Windows and lints `--all-targets --features test-support,vad-integration-probe`. The probe feature does not grant access to hardware. The live automatic startup check remains ignored by default.
- `tests/tests.rs` groups public contracts. `test-support` exposes the fake backend, synchronous rig and fixture builders for the desktop tests; service tests use the same helpers without a UI. Projection setup, the reduction monitor assertion and GPUI window helpers stay in the app.
- `cargo tree --locked -p moiren-service` must have no GPUI dependency. The app's architecture guard checks CI metadata (portable, tier 52) and dependency direction. See [verification](../verification.md) for the full gate.
