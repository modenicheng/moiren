# moiren-project

Portable persistence for Moiren: the versioned project document and
application preferences, their migration and validation, atomic on-disk
storage, the startup document assembly, and the diagnostics log path
convention (the per-user preferences directory is the single directory fact
source).

The contract — document versions, restore semantics, and verification
boundaries — lives in the crate guide:
[docs/development/crates/moiren-project.md](../../../docs/development/crates/moiren-project.md).
That guide is the single source of truth for this crate; do not restate it here.
