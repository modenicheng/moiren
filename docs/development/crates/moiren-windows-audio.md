# moiren-windows-audio

Crate guide. Repository top rules: [AGENTS.md](../../../AGENTS.md); development index: [../README.md](../README.md). Paths below are relative to the crate unless linked.

## Role

The professional Windows audio backend and its probes: WASAPI Shared/Exclusive and ASIO, engine-backed capture/render (`engine_backend`), process loopback, VAD support, clock adaptation, and hardware observation. The canonical boundary and thread model live in the [crate README](../../../crates/moiren-windows-audio/README.md) and [docs/platform/windows-audio-threads.md](../../platform/windows-audio-threads.md) — read the thread map before touching any callback path.

The supported backend is `ProfessionalBackend`: one graph can mix multiple WASAPI Shared/Exclusive endpoints and one stereo ASIO driver, with project-level 44.1–96 kHz f32/f64 Engine processing resampled against the 48 kHz native carrier. Graph IO is stereo; physical capture also accepts mono, render requires stereo, and multichannel or unusual channel masks are rejected before initialization. Intermediate DSP widths are independent of that native limit. See the [crate README](../../../crates/moiren-windows-audio/README.md) for the exact format and clock boundaries.

## Layout

- `src/engine_backend.rs` orchestrates the professional transport. `engine_backend/physical.rs` resolves and admits physical groups and binds live or null streams; `engine_backend/owner.rs` owns native stream lifetime and the clock handoff. `src/buffer_support.rs` exposes read-only buffer constraints shared with the application. Format negotiation stays in the WASAPI and ASIO adapters.
- `src/asio.rs`, `src/asio_rt_tests.rs`: ASIO capability probing and callback ownership. The `asio_rt_tests.rs` and `engine_backend/recovery_host_tests.rs` files are compiled only by `tools/rt-check`, not by this crate's test target.
- `src/bridge.rs`: the native follower-bridge workers that pair the portable clock machinery from [moiren-audio-clock](moiren-audio-clock.md) with native streams. This crate publicly re-exports `clock_bridge`, `latency`, `stats`, and `SessionDuration`/`DurationError`; `resample` and `servo` stay `pub(crate)`, and `clock` is re-exported only under `cfg(all(windows, feature = "probe-tools"))`. The clock/latency/duration suites live in that crate.
- `src/vad.rs` exposes a narrow facade over [moiren-vad-protocol](moiren-vad-protocol.md) (selected protocol types such as `Capabilities`, `Channels`, `PcmTicket` and the codecs, plus the Windows-gated client/PCM owner types); protocol-only items such as `PcmShape` and `ProtocolError` import directly from `moiren_vad_protocol::vad`. It hosts the Windows transport adapter: `src/vad/provider/` (lifecycle, transport, pcm workers), `src/vad/endpoint_name/` (MMDevice name evidence), plus `src/virtual_owner/`, `src/process_loopback.rs`, `src/session.rs` for virtual-device ownership, app loopback, and the activation gate.
- `src/session_mixer.rs` and `src/session_mixer/` host the COM session worker: subscriptions, per-session volume writes, move orchestration, and the per-application process-loopback meter workers. The row models it produces — `ApplicationSession`, `EndpointSessions`, `ApplicationMeter`, executable icons and the move/write protocol types — live in [moiren-windows-sessions](moiren-windows-sessions.md); import session row models from there, never re-declare them here.
- `src/usbip_playback.rs`, `src/usbip_playback/`: USB/IP UAC2 virtual devices, attach/detach, and the PCM bridge; the transport threads' MMCSS registration lives in the patched `usbip-audio` ([design 26](../../designs/26-usbip-transport-scheduling.md)).
- `src/probe.rs`, `src/exclusive_probe.rs`, `src/physical.rs`, `src/swdevice.rs`: example-only COM/WASAPI/SWDevice probe tooling, gated by `probe-tools` and never part of default library builds.
- `src/capture_packet.rs`, `src/codec.rs`: packet metadata and bounded format conversion; the remaining `tests/` suites cover ASIO acceptance, process loopback and the virtual boundary.

## Contracts

- Real-time callbacks do not allocate, lock, block, rebuild COM, or call into control-side code. COM objects stay on their native owner threads; preparation/negotiation/destruction stay off the audio thread. Document non-obvious unsafe and callback lifetimes.
- Keep the native interface contract narrow and explicit: do not silently widen channel counts/masks or promise end-to-end latency, XRUN-free operation, or multi-device compensation that is not measured.
- Probes must never change the system default device or volume, and their results are limited to the tested machine/app/format/duration. Hardware acceptance evidence belongs in `docs/validation/` or `docs/experiments/`, separate from portable tests.
- The C++ ACX/KMDF VAD driver is a separate project under [driver/vad](../../../driver/vad); do not assume a driver is installed, and keep the Rust ABI side ([moiren-vad-protocol](moiren-vad-protocol.md), [driver/vad/ABI.md](../../../driver/vad/ABI.md)) in sync.
- A USB/IP device's display name is Windows endpoint property-store state, not the USB product string. Windows seeds it from the device node's install-time name and keeps it when the same node re-attaches, so `PlaybackProvider` applies the requested name through `usbip_playback/naming.rs` after every attach and on rename. The PnP device-node name still comes from the descriptor and is not user-writable.

## Verification

```sh
cargo test --locked -p moiren-windows-audio
cargo test --locked -p moiren-windows-audio --features vad-probe,probe-tools --example vad_lifecycle --example vad_native --example vad_active_lifecycle
cargo build --locked -p moiren-windows-audio --examples --features probe-tools
```

Default tests are portable: they use locally implemented COM objects, kernel events, and pure statistics — they never open a real audio device. Device-touching runs are opt-in examples (`w00_*`, `exclusive_probe`, ASIO acceptance), and `tests/asio_acceptance.rs` is gated to Windows x64 hardware. CI's Miri matrix no longer runs on this crate: the portable `vad::pcm`/`vad_pcm_bridge` contracts moved to [moiren-vad-protocol](moiren-vad-protocol.md) with their suites, and the crate has no portable unsafe left; native RT contracts are shadow-compiled by `tools/rt-check`.

Renaming a USB/IP virtual device writes the endpoint property store, so manual acceptance needs real hardware: attach a device, rename it while audio is running, then detach and re-attach it. Each step must show the requested name in Windows, and the endpoint id and PnP device instance must not change.

## Docs

- [crate README](../../../crates/moiren-windows-audio/README.md) is canonical for backend behavior and hardware evidence.
- [Windows audio threads](../../platform/windows-audio-threads.md), [backend node validation](../../validation/backend-nodes.md), [ASIO v1 validation](../../validation/asio-v1.md), [managed routing design](../../designs/14-managed-routing-low-latency.md), [driver README](../../../driver/README.md).
- [Architecture rules](../architecture.md) for the cross-crate RT boundary.
