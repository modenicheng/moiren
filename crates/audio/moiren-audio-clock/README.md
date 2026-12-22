# moiren-audio-clock

Portable audio clock adaptation for native audio owners: bounded capture clock
bridges, follower servos, windowed-sinc SRC, latency telemetry and capture
statistics. Platform-transport independent; the only platform-specific code is
the cfg-isolated QPC read in `latency::clock`. `moiren-windows-audio` publicly
re-exports `clock_bridge`, `latency`, `stats`, and `SessionDuration`/`DurationError`;
`resample` and `servo` are `pub(crate)` there, and `clock` is re-exported only
under `cfg(all(windows, feature = "probe-tools"))`. `tools/rt-check`
shadow-compiles its consumers through a real dependency with the `shadow-rt`
feature.

The contract — role, invariants, editing rules, and verification boundaries —
lives in the crate guide:
[docs/development/crates/moiren-audio-clock.md](../../../docs/development/crates/moiren-audio-clock.md).
That guide is the single source of truth for this crate; do not restate it here.
