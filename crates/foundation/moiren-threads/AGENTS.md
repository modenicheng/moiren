# moiren-threads

Crate-local entry. Repository rules live in the development docs:

- [Top-level rules](../../../AGENTS.md)
- [Development index](../../../docs/development/README.md)
- [Crate guide](../../../docs/development/crates/moiren-threads.md)

Read the crate guide before editing. Summary: the process-wide registry of Moiren's own threads (`register_thread` parent-side, `ThreadGuard::enter` on the spawned thread); every new spawn site registers.
