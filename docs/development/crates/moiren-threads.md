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
- After `enter`, a realtime thread never touches the registry again: one
  `GetCurrentThreadId` call and one relaxed atomic store, plus the CLAP tag
  prime at boot. Rows are keyed by OS thread id; duplicated names get
  instance ordinals at snapshot time.
- `ThreadGuard::enter` is the single entry point where a realtime thread
  enters the engine; it primes CLAP's lazy per-thread tag here so the first
  audio block stays allocation-free. That is this crate's only, deliberate
  dependency on [moiren-plugins](moiren-plugins.md); no other `moiren-*` crate
  is a dependency, and engine state never enters here.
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
