# moiren-recorder

Crate guide. Repository top rules: [AGENTS.md](../../../AGENTS.md); development index: [../README.md](../README.md). Paths below are relative to the crate unless linked.

## Role

Control-side recording pipeline over the engine's recorder endpoints. The
engine keeps the bounded SPSC queue, its audio-thread observer, the
`recorder()` factory, `RecorderSettings` and the `RecorderState`/`RecorderStats`
counters (`moiren_engine::recorder`); this crate owns everything that happens
after a reader leaves the queue: format sinks, the dedicated
`"moiren-recording"` worker, and the recording entry points for plain readers
and for managed `EngineHost` reader handles. Extracted from the engine in
audit 2026-12-21 (04-2 step 2); the engine keeps no worker module and no
compatibility re-export.

## Layout

- `src/sink.rs`: the `RecordingSink` trait (plus the `Box<dyn RecordingSink>`
  forwarding impl) that every destination implements.
- `src/wav.rs`: `WavRecording` — IEEE float32 WAV with RIFF/fact length
  patching and the 32-bit size preflight.
- `src/mp3.rs` (feature `mp3`): `Mp3Recording`, `Mp3Encoding`, `Mp3Mode` and
  the shared `MP3_BITRATE_KBPS` ladder over the bundled LAME encoder.
- `src/flac.rs` (feature `flac`): `FlacRecording`, `FlacEncoding`,
  `FLAC_MAX_LEVEL` over the pure-Rust flacenc encoder, with the placeholder
  STREAMINFO patched at finish.
- `src/session.rs`: the worker — `RecordingSession` (`status`/`pause`/
  `resume`/`reattach`/`close_rebind`/`stop`/`finish`), `RecordingSource`, the
  rebindable `RecordingSession::start(reader, sink)` constructor, and the
  internal spawn/run/drain loop.
- `src/reader.rs`: `PlainRecording`, the entry-point trait implemented for the
  engine's `RecorderReader` (`record_wav`/`record_wav_now`/`record_mp3_now`/
  `record_flac_now`/`record_with_writer`).
- `src/managed.rs`: `ManagedRecording`, the entry-point trait implemented for
  the engine hub's `ManagedRecorderReader`. `record_rebindable_now` is the
  production path; the plain `record_*` family stays `#[doc(hidden)]` for the
  host recording tests. The shared spine claims the engine lease via
  `claim_lease()` and keeps its fixed order: claim → build the sink from the
  live channel count (a sink failure drops the lease, returning the reader to
  the slot) → optional preroll discard → hand the consumer to a session
  exactly once.
- `src/tests.rs` pins the engine endpoint contracts this crate drives; the
  `*/tests.rs` modules pin sink and worker behavior; `tests/host_recording.rs`
  runs the managed suite over a real `EngineHost` + fake backend (its
  `tests/support.rs` mirrors the engine's host support).

## Contracts

- File IO and finalization run on the recording worker thread only, never on
  RT. The worker owns the queue consumer while a session runs; while leased,
  raw reader queries return `None` and start/stop return `false`.
- `finish` waits out in-flight capture, drains the tail and reports
  finalization errors; `Drop` also stops and joins, so release session
  handles off RT. A slow destination can delay joining the worker and can
  drop whole blocks at the queue, but never holds a hub or reader-slot lock.
- Sink construction happens before the queue handover: a bad format or
  encoding fails with the reader returned unclaimed, so a failed start never
  truncates an existing destination.
- Engine lease semantics stay in the engine: `ManagedRecorderReader::
  claim_lease()` / `RecorderLease` (reader access, revocation-aware
  `finished`, `Drop` returns the reader to the slot). This crate only drives
  them; it never reaches into slot internals.
- The `mp3`/`flac` features gate the sink module and all of its public
  exports together: with the feature off, `Mp3Encoding`/`FlacEncoding` and
  the associated types and entry points do not exist. Consumers pass their
  own `mp3`/`flac` features through (`moiren-recorder/mp3`,
  `moiren-recorder/flac`).

## Verification

```sh
cargo test --locked -p moiren-recorder
cargo test --locked -p moiren-recorder --features mp3,flac --lib
cargo test --locked -p moiren-recorder --features mp3,flac --test host_recording
cargo clippy --locked -p moiren-recorder --all-targets --features mp3,flac -- -D warnings
```

CI maps the crate through its `[package.metadata.moiren.ci]` (tier 42 — above
moiren-engine 40, below moiren-app-model 44; portable; test/lint lanes pass
`mp3,flac`; no Miri — the crate is safe control-side code under
`#![forbid(unsafe_code)]`).

## Docs

- [crate README](../../../crates/audio/moiren-recorder/README.md).
- [moiren-engine](moiren-engine.md) for the queue endpoints and the
  `ManagedRecorderReader` lease protocol this crate consumes.
- [Architecture rules](../architecture.md) for the RT boundary the worker
  must respect.
