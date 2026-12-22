# moiren-engine

Crate guide. Repository top rules: [AGENTS.md](../../../AGENTS.md); development index: [../README.md](../README.md). Paths below are relative to the crate unless linked.

## Role

Realtime execution, non-RT compilation, and managed hosts. Transports live in `moiren-windows-audio`; this crate supports both f32 and f64 processing. `EngineHost` owns lifecycle and update coordination, `compiler` prepares immutable plans, and processors run them. The process-wide thread registry lives in [moiren-threads](moiren-threads.md); engine has no `threads` module and no compatibility re-export, and its own spawn sites import `moiren_threads` directly. The control-side recording pipeline (format sinks, worker session, recording entry points) lives in [moiren-recorder](moiren-recorder.md), and the control-side media playback pipeline (probe, decode, resample, channel mix, per-track analysis, session worker) lives in [moiren-media](moiren-media.md); engine keeps no `recorder` worker modules, no `media` pipeline modules, no codec dependencies, and no compatibility re-export of the moved paths.

## Layout

- `src/host.rs` plus `src/host/`: `EngineHost`, `EngineProject`, control/observer handles, edits, parameters, preparation, retirement, supervisor, snapshot, and signals. The host validates and commits transactions, activates at block boundaries, and keeps control-side reclamation separate.
- `src/compiler/` (`bindings.rs`, `plan.rs`, `storage.rs`, `update.rs`, `observers.rs`, `send.rs`): binding resolution, lowering, prepared storage, compatible updates, and send routing.
- `src/processor/`: `builtin` DSP (Gain/Balance/Mono/Swap, Pan, Compressor, Eq, Gate, Expander, Ducker, Limiter, Delay, Bus, ChannelMapper, ChannelSplitter), the `plugin` adapter, and the `RtProcessor`/`ProcessorError` contracts.
- `src/runtime.rs`, `src/buffer.rs`, `src/node.rs`, `src/boundary.rs`, `src/control.rs`, `src/sample.rs`: render loop, prepared buffers/IO, node configs, clock boundary, parameter routing, and sample traits.
- `src/recorder.rs`, `src/meter.rs`, `src/spectrum.rs`: the recorder queue endpoints (`recorder()` factory, `Recorder`/`RecorderReader`, `RecorderSettings`, stats) and observation taps.
- `src/media/` (`mod.rs`, `source.rs`): the media transport's realtime surface — the control-allocated SPSC ring (`MediaFeed`), its audio-thread source (`MediaSource`), and the `media_source()` factory with `MediaSettings`/`MediaGate`.
- `tests/` is one merged entry point (`tests/tests.rs`) whose modules are `audio_config/`, `buffer/`, `common/`, `compiler/`, `host/`, `io/`, and `runtime/`; `examples/` has the offline, logical-graph, managed-graph, plan-swap, compiler-optimization, and signal-state demos.

## Contracts

- No allocation, deallocation, blocking, or COM on the render path. Preparation, compilation, buffer/signal binding, and reclamation belong to control threads; retired plans and hosts return to non-RT.
- `EngineHost` owns compilation and launching; clients submit edits/parameters and must not compile, publish, restart, retire plans, or join device workers themselves. Handles and signal subscriptions do not keep audio alive; release the host off RT.
- Compatible updates transfer live IO endpoints and retain DSP state, node/send ramps, and signal bindings at a block boundary. Incompatible transport changes reclaim the owner and create a new epoch; old-epoch automation is not migrated.
- Parameter application is asynchronous and reported as requested → accepted → applied; do not treat submission as applied. Revision, owner, resource, and epoch identities are separate.
- Expander shares Gate's detector, sidechain conditioning, hold and gain smoothing. It keeps Gate's parameter IDs except 7 (Duck), and limits ratio to 1..20. The DSP and UI both use `Expander::target_reduction(level_db, threshold_db, ratio, knee_db, range_db)` for positive downward reduction: below the soft knee, `(ratio - 1) * (threshold_db - level_db)`, capped at `-range_db`. Gate retains its original ratio law. Defaults: -40 dBFS, 2:1, 6 dB knee, -24 dB range, 5 ms attack, 50 ms hold, 150 ms release and Auto detection.
- Signal-carrying dynamics nodes (Compressor/Gate/Expander/Ducker/Limiter) share two read-only observations — gain reduction and the effective detector source. The host prepares the pair together (one signal binding per topic), but each topic publishes only while subscribed and subscribes independently: gain reduction via `EngineObserver::gain_reduction_sources()`, the effective source via `EngineObserver::effective_sources()`. Ducker also binds a third topic, the filtered sidechain block peak (linear amplitude), available through `ManagedReductionSource::subscribe_detector_level()`.
- Recorder audio crosses a bounded SPSC queue; file writing and finalization stay off RT in [moiren-recorder](moiren-recorder.md), which claims the reader through `ManagedRecorderReader::claim_lease()` / `RecorderLease` and finalizes it when the endpoint is revoked. A slow destination can drop whole blocks.
- Media playlist audio crosses a control-allocated bounded SPSC ring; probe, decode, resample, and channel mixing run on the session's control-side worker in [moiren-media](moiren-media.md), and the audio thread only dequeues from the prepared ring.
- Channel Splitter lowers to one prepared kernel with a multichannel read and independent mono writes; signal routing uses the actual `PortId` for each output.
- Plugin aux buses: `PluginProcessor` clones the live descriptor's `buses.aux_inputs` at construction (design 27 R-bg); aux bus k rides logical input port `1 + k` (R-bh) and reaches the plugin already channel-adapted to the bus's declared width through the shared `sidechain_map` kernel in the f32 domain — one adaptation path, no equal-width fast path (R-bi). An unconnected bus reports `connected: false` with slices into a shared never-written zero plane, so the plugin-side all-zero contract holds without per-call clearing (R-bj). All aux staging — planes, pointer tables, view elements, gather/scatter scratch, zero plane — is allocated once in `from_prepared`; the render path only overwrites slots. `validate_io` keeps the main-bus-pair checks verbatim and scans every read port: port 0 is covered by the main pair, ports `1..=declared bus count` require `1..=MAX_CHANNELS` channels, any other port is rejected, and at least one input port is required — with zero declared buses this rejects every extra port, the pre-aux verdict. `supports_dynamic_sidechain_io` is `true`: sidechain plug/unplug/width edits change only auxiliary edges, so the same instance migrates across such plan swaps while every wiring fact is re-derived per block. At preparation, both construction paths reconcile the instance's reported buses against the scanned `settings.descriptor` (`processor::plugin::reconcile_plugin_buses`: main widths plus the aux `(index, channels)` sequence; labels, roles, defaults, aux outputs, and parameters are out of scope) — a mismatch takes the existing silent-plugin presentation with a message naming the first difference and asking for a rescan; the reuse path re-binds the surviving instance and never re-reconciles, and the reservation standing in for the candidate still holds every auxiliary port to the engine's channel budget.

## Verification

```sh
cargo test --locked -p moiren-engine
cargo test --locked -p moiren-engine --lib media
```

CI's Miri matrix runs only the `unsafe-contracts` suite on the merged `tests` binary, filtered to `buffer::`, `runtime::allocation::`, `runtime::plugin_reuse::`, `runtime::plugin_sidechain::`, and `runtime::sidechain_alloc::`, in stacked and Tree Borrows modes. Native RT contracts for the Windows owner live in `tools/rt-check` (`cargo test --locked --manifest-path tools/rt-check/Cargo.toml`); run it when touching the native boundary.

## Docs

- [crate README](../../../crates/moiren-engine/README.md): ownership/update/backend contracts and builtin-node behavior.
- Design records: [graph compiler](../../designs/05-graph-compiler.md), [compressor plan swap](../../designs/06-compressor-plan-swap.md), [Windows audio threads](../../platform/windows-audio-threads.md).
- Node-kind checklist and add-node wiring: [architecture.md](../architecture.md).
