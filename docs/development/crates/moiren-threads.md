# moiren-threads

Crate guide. Repository top rules: [AGENTS.md](../../../AGENTS.md); development index: [../README.md](../README.md). Paths below are relative to the crate unless linked.

## Role

The process-wide registry of Moiren's own threads: who spawned which named
thread, its OS thread id and `ThreadClass`, and the `snapshot` that the status
bar's per-thread performance panel reads. Every row is attributable to a
spawn site in this workspace. The module header in `src/lib.rs` is the
registration contract.

## Layout

- `src/lib.rs`: the whole crate — `register_thread`, `ThreadGuard` (`enter`,
  `thread_id`), `ThreadClass`, `ThreadInfo`, `snapshot`, the process-global
  registry and the inline registry behavior tests. Windows reads the OS id
  through `GetCurrentThreadId`; other platforms use a process-local counter.

## Contracts

- Registration is parent-side: call `register_thread` on the spawning thread
  next to `thread::Builder::spawn`, move the guard into the closure and make
  `ThreadGuard::enter` the closure's first statement. Every new spawn site
  registers. Dropping the guard unregisters the row.
- `ThreadGuard::enter` takes no registry lock: it records the thread id with
  one relaxed compare-exchange (a later `enter` keeps the first id; `thread_id`
  reads it with a relaxed load) and, for `ThreadClass::Rt` rows only, runs the
  one-time CLAP tag prime at boot so the first audio block stays allocation-free.
  Rows are keyed by OS thread id; duplicated names get instance ordinals at
  snapshot time.
- `ThreadGuard::enter` is the single entry point where a spawned thread
  reports itself, and only `Rt` rows prime CLAP. That is this crate's only,
  deliberate dependency on [moiren-plugins](moiren-plugins.md); no other
  `moiren-*` crate is a dependency, and engine state never enters here.
- `Drop` still takes the registry lock to unregister the row. Keep the guard
  alive for the thread's active phase and drop it outside RT (for example as
  the thread exits); `enter` does not detach the guard from the registry.
- The public API is unchanged from the former `moiren_engine::threads`;
  consumers import `moiren_threads` directly. Engine keeps no `threads`
  module and no compatibility re-export, so the compiler rejects old paths.

## Verification

```sh
cargo test --locked -p moiren-threads
cargo clippy --locked -p moiren-threads --all-targets -- -D warnings
```

CI maps the crate through its `[package.metadata.moiren.ci]` (tier 35 —
above moiren-plugins 30, below moiren-engine 40; portable; no Miri).

## Docs

- [crate README](../../../crates/foundation/moiren-threads/README.md).
- [Windows audio threads](../../platform/windows-audio-threads.md) for the
  worker threads that register here.
- [Architecture rules](../architecture.md) for the cross-crate RT boundary.
