# moiren-plugin-host

Dedicated host for split plugin UI lifecycles: it implements the engine's
`PluginLifecycleHost` with a native Win32 STA thread that owns plugin editor
windows, and keeps plugin instantiation off the audio thread. Non-Windows
targets build a stub backend that reports the host as unsupported.

The contract — what may enter this crate, dependency direction, and
verification boundaries — lives in the crate guide:
[docs/development/crates/moiren-plugin-host.md](../../../docs/development/crates/moiren-plugin-host.md).
That guide is the single source of truth for this crate; do not restate it here.
