# moiren-audio-clock

Crate guide. Repository top rules: [AGENTS.md](../../../AGENTS.md); development index: [../README.md](../README.md). Paths below are relative to the crate unless linked.

## Role

The portable clock adaptation layer shared by the platform transports: bounded capture clock bridges, follower servos, windowed-sinc SRC, latency telemetry, capture statistics, and the offline clock-fit analysis the probes report. Nothing here touches Win32 except the cfg-isolated QPC read in `latency::clock`; Linux builds compile the stub, so the crate stays portable. `moiren-windows-audio` publicly re-exports `clock_bridge`, `latency`, `stats`, and `SessionDuration`/`DurationError`; `resample` and `servo` remain `pub(crate)` there, and `clock` is public only under `cfg(all(windows, feature = "probe-tools"))`. `tools/rt-check` shadow-mounts the bridge/owner files that consume them through a real dependency with the `shadow-rt` feature.

## Layout

- `src/clock_bridge.rs` plus `src/clock_bridge/`: the fixed-capacity SPSC capture bridge (`CaptureIngress` producer, `ClockSource` consumer, `BridgeObserver` telemetry), rate clocks, and packet timing/age estimation. `capture_bridge_with_clock` is a doc-hidden seam for the WASAPI preparation path's age clock.
- `src/latency.rs` plus `src/latency/`: `TelemetryMode`/`MeasurementMethod`, the prepared latency budgets and queues (`budget.rs`), histogram telemetry (`telemetry.rs`), and the QPC clock (`clock.rs`, the crate's only unsafe).
- `src/resample.rs`: `StereoResampler` — windowed-sinc SRC with precomputed phase kernels and bounded storage; `crate::StereoFrame` (the stereo f64 carrier) lives in `src/lib.rs` and is re-exported by the owner crate's `native` module.
- `src/servo.rs`: occupancy-only `FollowerServo` arithmetic; `src/stats.rs`: packet statistics and the WASAPI buffer-flag constants (pinned by a cfg(windows) test against the SDK values); `src/duration.rs`: `SessionDuration` with the owner-facing `timeout_ms` seam; `src/clock.rs`: offline clock-fit analysis consumed by the probe-tools `physical` module through the owner crate's gated re-export.
- `tests/tests.rs` declares the clock, latency and duration suites (`clock_age`, `clock_bridge`, `clock_control`, `clock_faults`, `clock_rate`, `clock_startup`, `clock_timing`, `duration`, `latency`, `latency_budget`) with the shared simulation scaffolding in `tests/common/`; the counting allocator is `#[path]`-mounted from `moiren-windows-audio/tests/common/alloc_guard.rs`.

## Contracts

- Preparation is non-RT and allocation happens only there; `next_frame`, `push_frame`, `produce`, ingress `push_packet`, and servo `observe` run on RT threads without allocation, locking, or blocking. The `clock_bridge`/`latency` suites pin these allocation-free contracts through the counting allocator.
- The engine-facing surface (`RtAudioSink` on `CaptureIngress`, engine sample-rate validation) reads `moiren-engine` types; the crate must not depend on any platform transport crate.
- `NATIVE_SAMPLE_RATE` (48 kHz) is the native/default bridge output rate and every owner's target; `ClockBridgeConfig::with_engine_input` lets a caller configure another engine output rate. Resampler drift correction is clamped to the shared `CORRECTION_PPM_LIMIT`.
- The `shadow-rt` feature exists for `tools/rt-check` only: it exposes the resampler's bulk `produce`/`push` and occupancy counters; production owners refill and drain one frame at a time.

## Verification

```sh
cargo test --locked -p moiren-audio-clock
```

Default tests are portable simulations; they never open a device. CI runs them in the Linux and Windows test lanes, and the crate is dev-optimized (`[profile.dev.package.moiren-audio-clock]`) because the simulation suites are CPU-heavy. The cross-platform RT contracts that shadow-compile these modules live in `tools/rt-check`; hardware evidence stays in `docs/validation/` and `docs/experiments/`.

## Docs

- [Architecture rules](../architecture.md) for the cross-crate RT boundary and the tier table.
- [Windows audio threads](../../platform/windows-audio-threads.md) for the thread map of the transports that consume this crate.
