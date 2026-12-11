# moiren-plugins

CLAP/VST2/VST3 binary loading, scanning, and realtime plugin instances as a
deliberate leaf crate; it knows the plugin ABIs, nothing about the engine.

The contract — role, ABI boundaries, scanning model, and verification
boundaries — lives in the crate guide:
[docs/development/crates/moiren-plugins.md](../../docs/development/crates/moiren-plugins.md).
That guide is the single source of truth for this crate; do not restate it here.
