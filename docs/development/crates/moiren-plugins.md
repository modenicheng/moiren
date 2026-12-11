# moiren-plugins

Crate guide. Repository top rules: [AGENTS.md](../../../AGENTS.md); development index: [../README.md](../README.md). Paths below are relative to the crate unless linked.

## Role

Deliberately leaf crate: CLAP/VST2/VST3 binary loading, scanning, and realtime plugin instances. It knows the three plugin ABIs and its own `spec` types, nothing about the engine — the engine adapts live `PluginInstance`s onto its `RtProcessor` contract in `crates/moiren-engine/src/processor/plugin.rs`.

## Layout

- `src/clap/` (`abi.rs`, `mod.rs`), `src/vst2/`, `src/vst3/`: transcribed ABI declarations and per-format module/dispatch code. Do not "clean up" struct layouts, constants, or vtable order — they are byte-level contracts.
- `src/module.rs`: one live dynamic-library handle per canonical module path, with CLAP init/deinit running once per real load.
- `src/scan.rs`: filesystem-only candidate discovery, VST3 bundle resolution, and binary metadata. Standard roots cover CLAP and VST3. Custom roots and explicit imports can opt into VST2.
- `src/sandbox.rs`: out-of-process scanning and per-class probe results. The parent probes bounded batches with per-file deadlines and bisects batches that crash or time out. Everything uses file-based JSON reports: a child that diagnoses its own failure persists the reason in the report path and exits with a dedicated expected-failure code, which the parent maps to `SandboxError::Failed` instead of a crash.
- `src/instance.rs`, `src/spec.rs`: the format-agnostic realtime instance contract and parameter metadata.
- `src/editor.rs`: split audio/GUI ownership contracts (`PluginController` `!Send`, `EditorHostCallbacks`, `instantiate_split`, `SplitPluginInstance`) with lockless `rtrb` UI↔RT parameter ring buffers for CLAP (`clap.gui`/`clap.timer-support`/`clap.thread-check`), VST2 (`EFF_EDIT_*`/`audioMasterAutomate`/`MVS2` fallback), and VST3 (`IPlugView`/`IPlugFrame`/`IPlugViewContentScaleSupport`).
- `src/guard.rs`: control-side panic guard. Every non-RT host call into plugin code goes through `guarded`, which turns a Rust panic unwinding out of the plugin into `PluginError::PluginPanic` (plugin path + call site).
- `src/scanner.rs`: shared scanner subprocess entry for the installed desktop executable and the standalone `moiren-plugin-scanner` binary. The desktop dispatches its internal scanner mode before app startup, so `cargo run -p moiren-app` and the Windows installer each need only the desktop executable.
- `tests/plugin_ffi.rs` builds a self-contained gain fixture cdylib and exercises all three entry points; `tests/sandbox.rs` covers the scanner process; `examples/probe.rs` is a manual probe. Pass `--buses` as the first argument for a read-only bus/port/pin diagnostic (VST3 buses, CLAP ports, VST2 pins); it skips rendering and state round-trips. The ducker fixture (`tests/fixtures/ducker_plugin.rs`, design 27 S4a-3) declares the same sidechain-ducking class in all three formats from one source; its VST2 entry point is selected with `--cfg ducker_vst2` and built into a second product by the same test file.

## Contracts

- `PluginInstance::process` is the only realtime entry point. Its host plumbing (pointer tables, event queues, parameter containers) is preallocated at instantiation; no allocation, locking, or syscalls. A plugin's own RT behavior is its author's responsibility.
- Callback failures use inline error codes. The engine zero-fills failed blocks and exposes per-node fault counts through the confirmed plan. CLAP and VST3 keep factory defaults in their metadata. The engine seeds automation from live values when the format reports them after a preset restore. VST3 queues are sized for all exposed parameters at activation.
- The descriptor's widths and its bus list answer different questions. `input_channels` / `output_channels` are always the main bus pair's widths (one source of truth for the main width), while `buses` (`spec::PluginBusLayout`) lists only the buses beyond that pair: `spec::PluginAudioBus` entries with role `Sidechain` or `Aux` — `Main` exists as a role variant but never appears in the layout. VST3 fills `buses` on the instantiate path via `vst3::buses::discover_buses` (design 27 §4.2.3): one enumeration implementation for instantiation and the probe, metadata only, with a failed discovery logged and degraded to the empty layout so a loadable plugin keeps loading; CLAP fills `buses` on the instantiate path via `clap::ports::discover_ports` (design 27 §4.2.4) — the same single enumeration the probe uses, with port index 0 as the main port of each direction regardless of where the MAIN flag sits and later ports as sidechain/aux entries; VST2 fills `buses` when the effect opens via `vst2::pins::split_extra_inputs` (design 27 §4.2.5) — the same pin query and grouping the probe prints: the main input is the first `numOutputs` inputs (plugins with fewer keep the raw count and stay rejected), and the remaining pins group by `VST_PIN_IS_STEREO` into sidechain/aux buses, collapsing to one unnamed `Aux` bus when pin properties are unreadable or unlabeled; `merge_probe` copies `buses` wholesale from the live instance so it counts among the instance-probed capability fields. VST3 instantiation keeps every exposed auxiliary input active for the instance's lifetime (a refused activation is a typed `Init` failure, never a silent degradation) while auxiliary outputs stay recorded-but-inactive, and `process` serves each unconnected — or simply absent — aux entry from a backend-owned, never-written zero plane marked silent via `silenceFlags`, which is what keeps real sidechain plugins safe while the engine still passes `aux_inputs: &[]`. CLAP `process` likewise hands every declared port a buffer, with counts matching the discovery-time port counts per the official `process.h` contract: connected sidechain inputs get the caller's slices with a zero `constant_mask`, unconnected — or simply absent — ones are served from the backend's own never-written zero plane with the low `constant_mask` bits set (CLAP's read-sample-0 hint, not a silence flag), and each extra output port is fed the host's own scratch plane, cleared before the call and discarded after. VST2 `process` fills the effect's full `numInputs` pointer table the same way: the main width from `main_inputs`, each extra bus from its `aux_inputs` entry, and every unconnected — or simply absent — extra channel from an instantiation-time zero plane; VST2 has no silence flags, so those real zeros are the only silence guarantee.
- Scan untrusted plugins in the scanner subprocess. Process failures surface as a typed `SandboxError` for the affected module: diagnosed child failures map to `SandboxError::Failed`, crashes and timeouts to `Crashed`/`Timeout`. Keep the file-based report protocol.
- Keep the crate free of `moiren-*` dependencies (only `thiserror`, `serde`, `serde_json`, `libloading`, `rtrb` today). The engine depends on this crate, never the reverse.
- No Rust panic or unwind may cross an FFI boundary; keep ABI declarations and format-specific parameter units intact (CLAP plain values, VST2/VST3 normalized `0..1`).
- Control-side panic isolation: `instantiate`, state save/load, and preset query/select are wrapped in `catch_unwind` (`src/guard.rs`); a panic becomes `PluginError::PluginPanic` and the host survives. Honest boundary (verified empirically on Windows MSVC): the guard catches panics that unwind through the *host's* Rust runtime — host plumbing inside the frame, or plugin code sharing the host's runtime. Panics raised by a separately compiled Rust cdylib abort as "foreign exceptions" (each cdylib links its own std), C++ exceptions translated into SEH are not Rust unwinds, and segfaults were never catchable — all of those still take the process down, and a caught panic deliberately leaks the half-built plugin object instead of calling back into it. `Drop` teardown is unguarded (nothing to report to; calling back into a panicking plugin is unsound). `preset_names` degrades to an empty list because its signature cannot carry an error.
- `process` (the RT path) has no panic guard by design: unwinding across an `extern "C"` boundary is UB (the Rust `"C"` ABI aborts on unwind), `catch_unwind`'s panic path allocates, and segfaults were never Rust unwinds anyway. Runtime crash isolation requires out-of-process plugin instantiation — that is the follow-up campaign line (2026-11-11 audit, M3: "C++ ABI 无崩溃隔离"; scanning is already out of process, instantiation is not).

## Verification

```sh
cargo test --locked -p moiren-plugins
cargo build --locked -p moiren-plugins --bin moiren-plugin-scanner
cargo run --locked -p moiren-plugins --example probe
```

Tests spawn `rustc` to build the fixture and load real dylibs, so this crate is excluded from Miri and from CI's Miri matrix by design. Run it on the host OS; do not add device or UI dependencies.

## Docs

- [Plugin host design](../../designs/19-plugin-host-clap-vst.md)
- Engine-side adapter: [crates/moiren-engine/src/processor/plugin.rs](../../../crates/moiren-engine/src/processor/plugin.rs)
- [Architecture rules](../architecture.md) for the cross-crate node wiring.
