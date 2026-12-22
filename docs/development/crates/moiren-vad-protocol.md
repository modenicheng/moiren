# moiren-vad-protocol

Crate guide. Repository top rules: [AGENTS.md](../../../AGENTS.md); development index: [../README.md](../README.md). Paths below are relative to the crate unless linked.

## Role

The control-side ABI v2 contract with the [C++ VAD driver](../../../driver/vad): the little-endian wire protocol, capability/snapshot codecs, fixed-slot PCM bookkeeping, the f32 engine bridges, and — under `cfg(windows)` — the discovery, control client and direct PCM IO owner. The kernel header `driver/vad/include/moiren_vad.h` is the wire contract's canonical owner; `src/vad/protocol/abi_conformance.rs` parses it and fails on drift. `moiren-windows-audio::vad` re-exports only a narrow facade of protocol items for the adapter and its service/app/examples consumers; protocol-only types, constants and helpers import directly from `moiren_vad_protocol::vad`. The provider/lifecycle adapter and endpoint-name evidence reader remain in the owner crate.

## Layout

- `src/vad/protocol.rs` plus `src/vad/protocol/`: IOCTLs, capability flags, request/snapshot codecs, `StableEndpointId`, `PcmShape`, `PcmPacketStamp`, the create-reply codec, and the header conformance tests.
- `src/vad/format.rs`: interleaved PCM encode/decode (`Channels`, `SampleFormat`, `PcmFormatError`).
- `src/vad/pcm_slots.rs`: `PcmTicket` and the fixed-slot `SlotBook` shared by the transport and the host-side tests.
- `src/vad/pcm_bridge.rs`: `PcmPlaybackBridge`/`PcmMicrophoneBridge` — packet/f32-carrier conversion over the engine's `AudioReader`/`AudioWriter`; `diagnostic_qpc` is its only (cfg(windows)) unsafe.
- `src/vad/client.rs`, `control_io.rs`, `discovery.rs`, `pcm.rs`, `interface_path.rs` (cfg(windows) except `interface_path`): the control session, bounded overlapped IOCTL waits, SetupAPI discovery, and the direct PCM owner with its slot bookkeeping.
- `src/vad/tests.rs`: protocol codec/lifecycle tests. `tests/tests.rs` declares the `vad_pcm_bridge` zero-allocation contract suite; the counting allocator is `#[path]`-mounted from `moiren-windows-audio/tests/common/alloc_guard.rs`.

## Contracts

- Discovery, lifecycle, PCM IO, polling and cancellation drains belong on control/IO owner threads; the PCM helpers never perform IO on Engine render.
- Do not assume a driver is installed; discovery does not imply the interface is still present when opened. The Rust ABI side must stay in sync with [driver/vad/ABI.md](../../../driver/vad/ABI.md) — the conformance tests enforce the header, not the prose.
- Slot tickets are single-owner and single-epoch: reusing a physical slot cannot revive an old ticket; `SlotBook` rules are shared with the host-side simulation tests.
- The Miri vad-pcm suites run this crate's `vad_pcm_bridge` allocation-free gates on Linux; the cfg(windows) PCM owner compiles out there, exactly as before the extraction.

## Verification

```sh
cargo test --locked -p moiren-vad-protocol
```

Default tests are portable: synthetic packets, no driver or device. CI's Miri matrix runs the vad-pcm suites (stacked + tree borrows models), and `driver/vad/**` edits select this crate through its `includes` registration.

## Docs

- [Windows audio backend guide](moiren-windows-audio.md) for the provider/lifecycle adapter and how the VAD integrates with the engine transport.
- [Architecture rules](../architecture.md) for the cross-crate RT boundary and the tier table.
