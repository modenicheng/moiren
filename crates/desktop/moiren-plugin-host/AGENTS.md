# moiren-plugin-host

Crate-local entry. Repository rules live in the development docs:

- [Top-level rules](../../../AGENTS.md)
- [Development index](../../../docs/development/README.md)
- [Crate guide](../../../docs/development/crates/moiren-plugin-host.md)

Read the crate guide before editing. Summary: safe plugin UI lifecycle host over a dedicated Win32 STA thread (stub backend elsewhere); all unsafe Win32 FFI stays inside `src/win.rs`.
