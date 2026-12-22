# moiren-windows-sessions

Crate guide. Repository top rules: [AGENTS.md](../../../AGENTS.md); development index: [../README.md](../README.md). Paths below are relative to the crate unless linked.

## Role

The Windows audio session view models shared by [moiren-service](moiren-service.md) and the UI: the session-mixer row models (`ApplicationSession`, `EndpointSessions`, `SessionRowKind`, the `MoveStatus`/`MoveFailure`/`SessionWrite`/`MoveApplication` protocol types), executable icon pixels (`ApplicationIcon`, `read_application_icon`), and the lock-free `ApplicationMeter`/`ApplicationWindow` reading handle. The UI imports the row models directly from this crate; `moiren-service` consumes them for session control and, of these types, publicly re-exports only the move-result aliases (`MoveStatus`/`MoveFailure` as `VadApplicationMoveStatus`/`VadApplicationMoveFailure`). The COM session worker that observes sessions, writes volumes, orchestrates application moves and runs the per-application process-loopback meters stays in [moiren-windows-audio](moiren-windows-audio.md) (`src/session_mixer/` there) and is this crate's dependent, so the row models evolve without touching the transport crate.

The crate builds on every platform: row models and meters are portable, icon extraction is `cfg(windows)`. `platform = "portable"` in the CI metadata follows the same convention as moiren-windows-audio.

## Layout

- `src/lib.rs`: crate doc and a crate-internal `pub(crate) use moiren_audio_clock::NATIVE_SAMPLE_RATE;` re-export, so this crate does not expose the constant publicly. The application meter window duration is `frames / NATIVE_SAMPLE_RATE`; the constant's single owner stays [moiren-audio-clock](moiren-audio-clock.md) and this crate takes the ordinary dependency edge instead of duplicating the value.
- `src/session_mixer.rs`: the public row models. Field semantics are pinned by UI and service consumers — do not change them without updating both sides.
- `src/session_mixer/meter_readings.rs`: `ApplicationMeter`/`ApplicationWindow`/`ApplicationPublisher`, the lock-free double-buffered latest-window reading. The writer side (`new`, `publish`, `latch`, `reset_clip`, `retire`) is exercised only by the capture owner thread and the session-mixer worker in moiren-windows-audio; the single-publisher contract in the module header is what keeps the sequence bookkeeping meaningful.
- `src/session_mixer/icons.rs`: `cfg(windows)` executable icon extraction (Shell icon resource → GDI DIB render → straight-alpha BGRA8 pixels). Pure reads; it never starts the executable or queries another process.

## Contracts

- No COM surface, no thread spawning, no audio state: this crate is leaf view models only. Anything that opens a device, subscribes to COM events or spawns a worker belongs in moiren-windows-audio.
- `ApplicationMeter` publishes lock-free with one writer per meter. Never call the writer side from more than one thread; production writers live in moiren-windows-audio's process-loopback meter worker.
- Dependencies may only point at [moiren-audio-clock](moiren-audio-clock.md) (constants) and the `windows` crate (icon extraction). This crate must never depend on moiren-windows-audio — the edge is one-way, transport → sessions, which is what keeps the UI's build graph off the transport surface.
- `MoveApplication.token`/`generation` and `EndpointSessions.generation` are worker-protocol facts mirrored by moiren-service's route control; do not reinterpret them here.

## Verification

```sh
cargo test --locked -p moiren-windows-sessions
cargo clippy --locked -p moiren-windows-sessions --all-targets -- -D warnings
```

The unit tests cover the meter's double-buffered publication, clip/retire semantics, fixture windows, id stability and icon alpha recovery. The COM-side behavior these models describe is verified in moiren-windows-audio and the headless UI suites.

## Docs

- [crate README](../../../crates/moiren-windows-sessions/README.md).
- [Windows audio threads](../../platform/windows-audio-threads.md) for the worker threads that produce these rows.
- [Architecture rules](../architecture.md) for the cross-crate RT boundary.
