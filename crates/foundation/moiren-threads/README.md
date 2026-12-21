# moiren-threads

The process-wide registry of Moiren's own threads: `register_thread` on the
spawning thread, `ThreadGuard::enter` on the spawned thread, `ThreadClass` for
the kind of work, and `snapshot` for the status bar's per-thread performance
panel.

The contract — registration discipline, the CLAP thread-tag prime, and the
dependency boundary — lives in the crate guide:
[docs/development/crates/moiren-threads.md](../../../docs/development/crates/moiren-threads.md).
That guide is the single source of truth for this crate; do not restate it here.
