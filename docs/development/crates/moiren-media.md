# moiren-media

Crate guide. Repository top rules: [AGENTS.md](../../../AGENTS.md); development index: [../README.md](../README.md). Paths below are relative to the crate unless linked.

## Role

Control-side media playback pipeline over the engine's media endpoints. The
engine keeps the bounded SPSC ring, its audio-thread source, the
`media_source()` factory and `MediaSettings`/`MediaGate`
(`moiren_engine::media`); this crate owns everything that happens off the
audio thread: container probing, decoding, resampling and channel mapping,
the one-shot per-track analysis behind the playlist UI (tags, cover bytes,
waveform peaks), and the playback session whose worker chains the pipeline
and fills the ring. Extracted from the engine in audit 2026-12-21 (04-2 step
4); the engine keeps no decoder, no session worker and no compatibility
re-export of the moved paths.

## Layout

- `src/probe.rs`: `probe_path`/`probe_source` and `MediaInfo` — container
  identification, first audio track selection, and the parameter validation
  the rest of the pipeline repeats. `open_format` (crate-visible) opens the
  very same way so probe and decode always report the same truth.
- `src/decode.rs`: `Decoder` — pull API appending bounded numbers of
  interleaved frames at the source sample rate; seek support and the bounded
  cold-start failure defense.
- `src/resample.rs`: `Resampler` — fixed-ratio multi-channel resampler
  (32-tap windowed-sinc, 256 phase tables, exact rational output positions);
  `process`/`flush` do not allocate internal storage, lock or fail, but they
  append to the caller-owned `out: Vec<f32>`, which may grow.
- `src/mix.rs`: `map_channels` — the channel-count policy (mono average,
  mono duplicate, first-N copy) every media node converts through.
- `src/analyze.rs`: `read_tags_path`/`analyze_peaks_path` and `TrackTags`/
  `CoverArt` — the one-shot per-track analysis (bounded metadata packets,
  normalized waveform peaks) the service runs on a control-side worker.
- `src/session.rs`: `PlaybackSession` (`spawn`/`load`/`load_source`/`play`/
  `pause`/`seek`/`stop`/`set_loop_current`/`status`/`reclaim_feed`/`reattach`),
  `PlaybackState`/`PlaybackStatus`, `ReattachError`/`ReattachRefusal`, and
  the shared mailbox ordering protocol.
- `src/session/worker.rs`: the worker state machine — decode → resample →
  channel map → ring fill, the position `(origin, baseline)` anchoring, the
  drain-then-switch protocol, and reattach parking.
- `src/error.rs`: `MediaError`, the payload-free failure enum mapped to
  fault-cause keys by the service.
- `src/session_tests.rs` (mounted as `session::tests` via `#[path]`): the
  behavior suite — real worker threads against a control-side stand-in for
  the audio callback (`Rig`), fixtures embedded from `tests/fixtures/media`.
- `tests/fixtures/media/`: tiny synthetic sine-tone fixtures (wav/flac/mp3/
  ogg/m4a plus a truncated mp3), also read across crates by the service and
  app tests via relative paths.

## Contracts

- Decode, file IO and analysis run on the session worker or the caller's
  control thread, never on RT. The worker registers as
  `moiren_threads::ThreadClass::Control`.
- Public session methods never block on the worker: they enqueue commands,
  flip the shared gate and snapshot status. All worker IO, including
  `load`'s file open, happens on the worker thread. `Drop` stops and joins,
  so release session handles off RT.
- The session drives only the engine's public endpoint surface: it claims a
  `MediaFeed` from `media_source()`, observes `played_frames`/`free_frames`,
  and publishes gates. It never reaches into engine slot internals.
- Position semantics: `position_frames` counts frames the listener has
  actually heard; seeks rewrite the anchor before the drain, track switches
  drain the old ring first, and a timed-out drain parks without pushing
  until a reattach delivers a replacement feed.
- The crate is safe code (`#![forbid(unsafe_code)]` at the crate root); the
  engine endpoints it drives keep their portable unsafe contracts under
  moiren-engine's own Miri suites.

## Verification

```sh
cargo test --locked -p moiren-media --lib
cargo clippy --locked -p moiren-media --all-targets -- -D warnings
```

CI maps the crate through its `[package.metadata.moiren.ci]` (tier 43 —
above moiren-recorder 42, below moiren-app-model 44; portable; no features
and no Miri — safe control-side code). Fixture edits fan out to the service
and app tests that read `tests/fixtures/media` across crates.

## Docs

- [crate README](../../../crates/audio/moiren-media/README.md).
- [moiren-engine](moiren-engine.md) for the ring endpoints and the media
  signal lease this crate fills.
- [Architecture rules](../architecture.md) for the RT boundary the worker
  must respect.
