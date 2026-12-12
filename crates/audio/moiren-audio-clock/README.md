# moiren-audio-clock

Portable audio clock adaptation for native audio owners: bounded capture clock
bridges, follower servos, windowed-sinc SRC, latency telemetry and capture
statistics. Platform-transport independent; the only platform-specific code is
the cfg-isolated QPC read in `latency::clock`. `moiren-windows-audio`
re-exports the modules at their original paths, and `tools/rt-check`
shadow-compiles its consumers through a real dependency.

The contract — role, invariants, editing rules, and verification boundaries —
lives in the crate guide:
[docs/development/crates/moiren-audio-clock.md](../../../docs/development/crates/moiren-audio-clock.md).
That guide is the single source of truth for this crate; do not restate it here.
